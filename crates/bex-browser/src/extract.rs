//! Archives in the list: extracting, compressing, and opening a file that is inside one.

use std::{
    fs::Metadata,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc::{SyncSender, sync_channel},
    },
    time::{Duration, SystemTime},
};

use bex_archive::{Ask, Conflict, CreateOptions, ExtractOptions, Layout, Resolution, Why};
use bex_core::{
    Location,
    error::{Error, ErrorKind},
    path::LocalPath,
};
use bex_ops::{Answer, External, JobKind};
use bex_platform::{ChosenFolder, FolderQuestion, OpenAs, PARTIAL_SUFFIX, Secret};
use bex_workbench::{Dialog, DialogAnswer, TabItem as _, show_dialog};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui::{App, AppContext as _, Context, PathPromptOptions, Task, Window};

use crate::{
    commands::owner_of,
    locked::{ask_for_password, is_locked},
    shared::Shared,
    tab::{FilesTab, is_archive_file},
    work::Then,
};

/// Copies of files that were opened inside archives or in S3 are deleted after this long, when Bex starts.
const KEEP_OPENED: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the files go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Into {
    /// Beside the archive, in a folder with its name.
    Folder,
    /// Beside the archive.
    Here,
    /// Where the person says.
    Chosen,
}

/// Something only the person can decide, asked by the thread that extracts. It waits for the answer.
enum Question {
    Password {
        archive: String,
        wrong: bool,
        reply: SyncSender<Option<Secret>>,
    },
    Large {
        unpacked: u64,
        reply: SyncSender<Option<()>>,
    },
}

struct Asker<'a> {
    job: &'a External,
    archive: &'a Location,
    questions: mpsc::UnboundedSender<Question>,
    /// Files that the person chose to leave out.
    skipped: AtomicU64,
}

impl Asker<'_> {
    /// `None` when the person cancels, and when there is no window any more to ask in.
    fn ask<T>(&self, question: impl FnOnce(SyncSender<Option<T>>) -> Question) -> Option<T> {
        let (reply, answer) = sync_channel(1);
        self.questions.unbounded_send(question(reply)).ok()?;
        answer.recv().ok().flatten()
    }
}

impl Ask for Asker<'_> {
    fn password(&self, archive: &str, wrong: bool) -> Option<Secret> {
        let archive = archive.to_owned();
        self.ask(|reply| Question::Password {
            archive,
            wrong,
            reply,
        })
    }

    /// The same question as for copying, with the dates and "Skip" for each file.
    fn conflicts(&self, conflicts: &[Conflict]) -> Option<Vec<Resolution>> {
        let asks = conflicts.iter().map(|conflict| {
            bex_ops::Ask::Conflict(bex_ops::Conflict {
                from: self.archive.clone(),
                to: Location::Local(conflict.path.clone()),
                new: conflict.new.clone(),
                old: conflict.existing.clone(),
                from_this_job: false,
            })
        });
        let answers = self.job.ask(asks.collect()).ok()?;
        let answers: Vec<_> = answers.iter().map(resolution).collect();
        let skipped = answers.iter().filter(|one| **one == Resolution::Skip);
        self.skipped.fetch_add(skipped.count() as u64, Relaxed);
        Some(answers)
    }

    fn large(&self, unpacked: u64, _: u64) -> bool {
        self.ask(|reply| Question::Large { unpacked, reply })
            .is_some()
    }
}

/// Everything that is not clearly a "replace" leaves the file alone that is there.
pub(crate) fn resolution(answer: &Answer) -> Resolution {
    match answer {
        Answer::Replace => Resolution::Replace,
        Answer::KeepBoth => Resolution::KeepBoth,
        _ => Resolution::Skip,
    }
}

/// For a file that is only opened or dragged: nobody is asked in the middle of it.
#[derive(Default)]
pub(crate) struct Opens {
    /// The archive needs a password, and there is none or a wrong one.
    pub locked: AtomicBool,
}

impl Ask for Opens {
    fn password(&self, _: &str, _: bool) -> Option<Secret> {
        self.locked.store(true, Relaxed);
        None
    }

    fn conflicts(&self, _: &[Conflict]) -> Option<Vec<Resolution>> {
        None // the folder is a new one
    }

    fn large(&self, _: u64, _: u64) -> bool {
        true
    }
}

/// The folder on a disk that a place is in: for an archive in an archive, the one with the outer archive.
pub(crate) fn folder_on_disk(at: &Location) -> Option<LocalPath> {
    let mut at = at.parent()?;
    loop {
        match at {
            Location::Local(folder) => return Some(folder),
            Location::Archive { ref file, .. } => at = file.parent()?,
            _ => return None,
        }
    }
}

/// "Extract to…": where to, and whether to go there afterwards. `None` if the person closes the dialog.
fn ask_where(
    start: Option<LocalPath>,
    window: &Window,
    cx: &App,
) -> Task<Option<(LocalPath, bool)>> {
    let question = FolderQuestion {
        start,
        button: "Extract".into(),
        option: Some(("Show files when finished".into(), true)),
    };
    let (reply, chosen) = oneshot::channel();
    let shell = &Shared::of(cx).services.platform.shell;
    shell.choose_folder(
        owner_of(window),
        question,
        Box::new(move |chosen| _ = reply.send(chosen)),
    );
    cx.spawn(async move |cx| match chosen.await.ok()? {
        Ok(ChosenFolder { folder, option }) => Some((folder, option)),
        Err(error) if error.kind() == ErrorKind::Unsupported => {
            let options = PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Extract".into()),
            };
            let chosen = cx.update(|cx| cx.prompt_for_paths(options));
            let paths = chosen.await.ok()?.ok()??;
            Some((LocalPath::from_path(paths.first()?)?, true))
        }
        Err(error) => {
            if !error.is_cancelled() {
                log::warn!("cannot ask for a folder: {error}");
            }
            None
        }
    })
}

impl FilesTab {
    /// The archives that "Extract" is about: the one that is open, or the selected ones. Empty when something else is
    /// selected too.
    pub(crate) fn archives(&self, cx: &gpui::App) -> Vec<Location> {
        if let Location::Archive { file, .. } = self.place() {
            return vec![(**file).clone()];
        }
        // Looking at every item of a large selection would take longer than a frame.
        let selection = self.selection(cx);
        if selection.is_empty() || selection.count > 200 {
            return Vec::new();
        }
        let items = selection.items();
        let all = items
            .iter()
            .all(|item| is_archive_file(&item.entry.name, item.entry.kind));
        if !all {
            return Vec::new();
        }
        items.into_iter().map(|item| item.location).collect()
    }

    pub(crate) fn extract(&mut self, into: Into, window: &mut Window, cx: &mut Context<Self>) {
        let archives = self.archives(cx);
        if archives.is_empty() {
            return;
        }
        // Inside an archive "Extract to…" is about what is selected there.
        let only = match self.place() {
            Location::Archive { .. } if into == Into::Chosen => {
                let items = self.selection(cx).items();
                let inner = |location| match location {
                    Location::Archive { inner, .. } => Some(inner),
                    _ => None,
                };
                items
                    .into_iter()
                    .filter_map(|item| inner(item.location))
                    .collect()
            }
            _ => Vec::new(),
        };
        let layout = match into {
            Into::Here => Layout::Here,
            Into::Chosen if !only.is_empty() => Layout::Here,
            _ => Layout::Folder,
        };
        let options = ExtractOptions {
            layout,
            only,
            ..ExtractOptions::default()
        };
        if into != Into::Chosen {
            for archive in archives {
                if let Some(Location::Local(folder)) = archive.parent() {
                    let shows = !matches!(self.place(), Location::Local(_));
                    self.extract_into(archive, folder, options.clone(), shows, window, cx);
                }
            }
            return;
        }
        let start = archives.first().and_then(folder_on_disk);
        let chosen = ask_where(start, window, cx);
        cx.spawn(async move |this, cx| {
            let Some((folder, shows)) = chosen.await else {
                return;
            };
            this.update(cx, |tab, cx| {
                tab.in_window(cx, move |tab, window, cx| {
                    for archive in archives {
                        let (folder, options) = (folder.clone(), options.clone());
                        tab.extract_into(archive, folder, options, shows, window, cx);
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    /// Takes items out of an archive into a folder: pasting what was copied there. `items` are all in one archive.
    pub(crate) fn extract_items(
        &mut self,
        items: Vec<Location>,
        folder: LocalPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut archive = None;
        let mut only = Vec::new();
        for item in items {
            if let Location::Archive { file, inner } = item {
                archive.get_or_insert(file);
                only.push(inner);
            }
        }
        let Some(archive) = archive else {
            return;
        };
        let options = ExtractOptions {
            layout: Layout::Here,
            only,
            ..ExtractOptions::default()
        };
        self.extract_into((*archive).clone(), folder, options, false, window, cx);
    }

    /// `shows`: goes to the folder afterwards, if another one is on the screen.
    fn extract_into(
        &mut self,
        archive: Location,
        folder: LocalPath,
        options: ExtractOptions,
        shows: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let services = Shared::of(cx).services.clone();
        let (archives, backends) = (services.archives, services.backends);
        let (questions, mut asked) = mpsc::unbounded();
        let (file, into) = (archive.clone(), folder.clone());
        let job = services.ops.run(
            JobKind::Extract,
            vec![archive.clone()],
            Some(Location::Local(folder.clone())),
            move |job| {
                let asker = Asker {
                    job,
                    archive: &file,
                    questions,
                    skipped: AtomicU64::new(0),
                };
                let done = archives
                    .extract(&backends, &file, &into, &options, &asker, job.ctl())
                    .inspect_err(|error| {
                        // Cancel in one of its questions: the person knows, so it is no failure to report.
                        if error.is_cancelled() {
                            job.ctl().cancel();
                        }
                    })?;
                match asker.skipped.into_inner() {
                    0 => {}
                    skipped => job.skipped(skipped),
                }
                for path in &done.created {
                    let at = Location::Local(path.clone());
                    let entry = backends.for_location(&at).and_then(|b| b.stat(&at));
                    if let Ok(entry) = entry {
                        job.made(&at, &entry);
                    }
                }
                for path in &done.replaced {
                    job.replaced(&Location::Local(path.clone()));
                }
                for problem in done.problems {
                    let error = match problem.why {
                        Why::Failed(error) => error,
                        Why::Outside => Error::other("It tried to extract outside this folder"),
                        Why::Link => Error::other("It is a link"),
                    };
                    // A place that shows the name. It leads nowhere: the file was not extracted.
                    let at = Location::Archive {
                        file: file.clone().into(),
                        inner: problem.path.into(),
                    };
                    job.problem(&at, error);
                }
                Ok(())
            },
        );
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            while let Some(question) = asked.next().await {
                // Without a window the question goes, and with it the answer: that cancels.
                handle
                    .update(cx, |_, window, cx| answer(question, window, cx))
                    .ok();
            }
        })
        .detach();
        let here = self.place().is_same(&Location::Local(folder.clone()));
        let then = if here || !shows {
            Then::Select
        } else {
            Then::Reveal(Location::Local(folder))
        };
        self.follow(job, then, window, cx);
    }

    /// Packs what is selected into a zip beside it, and starts editing its name.
    pub(crate) fn compress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.changeable().and_then(Location::local).cloned() else {
            return;
        };
        let items: Vec<Location> = self
            .selection(cx)
            .items()
            .into_iter()
            .map(|item| item.location)
            .collect();
        if items.is_empty() {
            return;
        }
        let services = Shared::of(cx).services.clone();
        let (archives, backends) = (services.archives, services.backends);
        let all = items.clone();
        let job = services.ops.run(
            JobKind::Compress,
            items,
            Some(Location::Local(folder.clone())),
            move |job| {
                let name = bex_archive::zip_name(&all);
                let target = folder
                    .join(name.as_str())
                    .ok_or_else(|| Error::other("The archive can't have this name"))?;
                let options = CreateOptions::default();
                let made = archives.create_zip(&backends, &all, &target, &options, job.ctl())?;
                let at = Location::Local(made.file);
                let entry = backends.for_location(&at)?.stat(&at)?;
                job.made(&at, &entry);
                for problem in made.problems {
                    if let (Some(path), Why::Failed(error)) =
                        (LocalPath::parse(&problem.path), problem.why)
                    {
                        job.problem(&Location::Local(path), error);
                    }
                }
                Ok(())
            },
        );
        self.follow(job, Then::Edit, window, cx);
    }

    /// Opens a file that is inside an archive: a copy of it, which can't be changed so that nobody loses work in it.
    pub(crate) fn open_from_archive(
        &mut self,
        at: Location,
        how: OpenAs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Location::Archive { file, inner } = &at else {
            return;
        };
        let (file, inner) = ((**file).clone(), inner.clone());
        let services = Shared::of(cx).services.clone();
        let (archives, backends) = (services.archives, services.backends);
        let extracted = cx.background_spawn(async move {
            let place = make_folder_to_open()?;
            let options = ExtractOptions {
                layout: Layout::Here,
                only: vec![inner],
                ..ExtractOptions::default()
            };
            let ctl = bex_core::job::JobCtl::new();
            let answers = Opens::default();
            let done = archives
                .extract(&backends, &file, &place, &options, &answers, &ctl)
                .map_err(|error| match answers.locked.load(Relaxed) {
                    true => ErrorKind::Auth.into(),
                    false => error,
                })?;
            let made = done.created.into_iter().next();
            let why = done
                .problems
                .into_iter()
                .find_map(|problem| match problem.why {
                    Why::Failed(error) => Some(error),
                    _ => None,
                });
            let made = made
                .ok_or_else(|| why.unwrap_or_else(|| Error::other("It could not be extracted")))?;
            make_read_only(&made.to_path_buf()).ok();
            Ok::<_, Error>(made)
        });
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let extracted = extracted.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |tab, cx| match extracted {
                        Ok(path) => tab.open_file(Location::Local(path), how, window, cx),
                        Err(error) if is_locked(&at, &error) => {
                            tab.ask_password(Some((at, Some(how))), false, window, cx);
                        }
                        Err(error) => tab.could_not_open(&at, &error, window, cx),
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }
}

/// Makes an empty folder for a file that is only there to be opened. Blocks.
pub(crate) fn make_folder_to_open() -> Result<LocalPath, Error> {
    let folder = opened_folder().join(unique());
    let place = LocalPath::from_path(&folder)
        .ok_or_else(|| Error::other("There is no folder for temporary files"))?;
    std::fs::create_dir_all(&folder).map_err(Error::from)?;
    Ok(place)
}

/// Where files from archives go to be opened.
pub(crate) fn opened_folder() -> PathBuf {
    std::env::temp_dir().join("Bex").join("opened")
}

/// A folder name that no other one has: two files with the same name can be open at once.
pub(crate) fn unique() -> String {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}-{:x}", std::process::id(), now.as_nanos())
}

/// Makes a file one that programs don't change. Blocks.
pub(crate) fn make_read_only(file: &Path) -> Result<(), Error> {
    set_read_only(file, true).map_err(Error::from)
}

pub(crate) fn set_read_only(file: &Path, on: bool) -> std::io::Result<()> {
    let mut permissions = std::fs::metadata(file)?.permissions();
    permissions.set_readonly(on);
    std::fs::set_permissions(file, permissions)
}

/// Deletes the copies that were opened from archives and from S3 more than a day ago. Blocks.
pub(crate) fn forget_opened() {
    forget_opened_in(&opened_folder(), KEEP_OPENED);
}

fn forget_opened_in(opened: &Path, keep: Duration) {
    let Ok(folders) = std::fs::read_dir(opened) else {
        return; // there never was one
    };
    for folder in folders.flatten() {
        let Ok(about) = folder.metadata() else {
            continue;
        };
        let modified = about.modified();
        let old = modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > keep));
        // The time it was made is asked for because the other one changes with every file that comes or goes.
        if old && let Ok(made) = about.created() {
            // A copy is read-only, and has the date of its original.
            forget_copies(&folder.path(), &|_, about| {
                about.permissions().readonly() && about.modified().is_ok_and(|at| at <= made)
            });
        }
    }
}

/// Deletes the copies in a folder that was made for them, and the folder if nothing else is in it.
///
/// `is_untouched` tells our copies from what somebody has changed all the same, or saved beside the copy, because that is
/// the folder their program offered. It is their work, and there may be no other copy of it.
pub(crate) fn forget_copies(folder: &Path, is_untouched: &dyn Fn(&Path, &Metadata) -> bool) {
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, Ok(about)) = (file.path(), file.metadata()) else {
            continue;
        };
        if about.is_dir() {
            forget_copies(&path, is_untouched);
            continue;
        }
        let unfinished = file.file_name().to_string_lossy().ends_with(PARTIAL_SUFFIX);
        let untouched = is_untouched(&path, &about);
        let read_only = about.permissions().readonly();
        if untouched || unfinished {
            // Windows doesn't delete read-only files. One that a program has open stays what it was.
            let deleted = set_read_only(&path, false).and_then(|()| std::fs::remove_file(&path));
            if deleted.is_err() && untouched && read_only {
                set_read_only(&path, true).ok();
            }
        }
    }
    std::fs::remove_dir(folder).ok();
}

fn answer(question: Question, window: &mut Window, cx: &mut gpui::App) {
    match question {
        Question::Password {
            archive,
            wrong,
            reply,
        } => {
            let answer = move |secret, _: &mut Window, _: &mut App| _ = reply.send(secret).ok();
            ask_for_password(&archive, wrong, "Extract", None, answer, window, cx);
        }
        Question::Large { unpacked, reply } => {
            let size = Shared::of(cx).services.platform.format.size(unpacked);
            show_dialog(
                Dialog::new("large", "This archive unpacks to a lot more", "Extract")
                    .message(format!(
                        "It will take {size} on the disk. Archives made to fill a disk look like this too."
                    ))
                    .start_on_cancel()
                    .on_answer(move |answer, _, _| {
                        let goes_on = (answer == DialogAnswer::Primary).then_some(());
                        reply.send(goes_on).ok();
                    }),
                window,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Somebody's work is never deleted, whatever their program did with the copy.
    #[test]
    fn only_untouched_copies_are_forgotten() {
        let opened = tempfile::tempdir().expect("a folder");
        let copy = |folder: &str, name: &str| {
            let folder = opened.path().join(folder);
            std::fs::create_dir_all(&folder).expect("a folder");
            let file = folder.join(name);
            std::fs::write(&file, name).expect("a file");
            file
        };
        // With the date of its original, as copies have.
        let ours = |folder: &str, name: &str| {
            let file = copy(folder, name);
            let original = SystemTime::now() - Duration::from_secs(1000);
            let open = std::fs::File::options().write(true).open(&file);
            open.and_then(|open| open.set_modified(original))
                .expect("a date");
            make_read_only(&file).expect("it is ours");
            file
        };
        let untouched = ours("1", "readme.txt");
        let below = ours("2/docs", "guide.txt");
        let half = copy("3", &format!("video.mp4{PARTIAL_SUFFIX}"));
        // The program took the mark away and saved.
        let changed = copy("4", "plan.docx");
        // It offered to save under another name, in the same folder.
        let original = ours("5", "notes.txt");
        let beside = copy("5", "notes 2.txt");
        // Some programs put the mark back after they have saved.
        std::thread::sleep(Duration::from_millis(20));
        let marked_again = copy("6", "todo.txt");
        make_read_only(&marked_again).expect("it is ours");

        forget_opened_in(opened.path(), Duration::from_secs(3600));
        assert!(untouched.exists(), "opened a moment ago");

        std::thread::sleep(Duration::from_millis(20));
        forget_opened_in(opened.path(), Duration::ZERO);
        for gone in [&untouched, &below, &half, &original] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        for kept in [&changed, &beside, &marked_again] {
            assert!(kept.exists(), "{}", kept.display());
        }
        let left = std::fs::read_dir(opened.path()).expect("the folder");
        assert_eq!(left.count(), 3, "empty folders are gone");
    }
}
