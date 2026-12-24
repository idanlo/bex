//! Archives in the list: extracting, compressing, and opening a file that is inside one.

use std::{
    path::PathBuf,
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
use bex_platform::{ChosenFolder, FolderQuestion, OpenAs, Secret};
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

/// Copies of files that were opened inside archives are deleted after this long, when Bex starts.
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

/// For a file that is only opened: nobody is asked in the middle of it.
#[derive(Default)]
struct Opens {
    /// The archive needs a password, and there is none or a wrong one.
    locked: AtomicBool,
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
            let path = made.to_path_buf();
            if let Ok(about) = std::fs::metadata(&path) {
                let mut permissions = about.permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(&path, permissions).ok();
            }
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
                            tab.ask_password(Some((at, how)), false, window, cx);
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
fn opened_folder() -> PathBuf {
    std::env::temp_dir().join("Bex").join("opened")
}

/// A folder name that no other one has: two files with the same name can be open at once.
fn unique() -> String {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}-{:x}", std::process::id(), now.as_nanos())
}

/// Deletes what was opened from archives more than a day ago. Blocks.
pub(crate) fn forget_opened() {
    let Ok(folders) = std::fs::read_dir(opened_folder()) else {
        return; // there never was one
    };
    for folder in folders.flatten() {
        let old = folder
            .metadata()
            .and_then(|about| about.modified())
            .is_ok_and(|made| made.elapsed().is_ok_and(|age| age > KEEP_OPENED));
        if !old {
            continue;
        }
        // Read-only files can't be deleted, and these are.
        for file in std::fs::read_dir(folder.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(about) = file.metadata() {
                let mut permissions = about.permissions();
                #[expect(clippy::permissions_set_readonly_false, reason = "a file of ours")]
                permissions.set_readonly(false);
                std::fs::set_permissions(file.path(), permissions).ok();
            }
        }
        std::fs::remove_dir_all(folder.path()).ok();
    }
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
