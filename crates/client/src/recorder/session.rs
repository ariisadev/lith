//! Continuous recording: finished replay segments are copied beside the clips and joined on stop.

use super::{
    Known, Shared, all_segments, export_segments, next_segment, segment_indexes, segment_number,
};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const PREFIX: &str = ".lith-recording-";
const INDEX: &str = "index.csv";
/// The index is renamed to this once the clip exists, so an interrupted cleanup can resume.
const DONE: &str = "done.csv";
/// The index of a folder whose good part is a clip already.
const DAMAGED: &str = "damaged.csv";
const TRACKS: &str = "tracks.txt";
/// Ends the name of a segment that is still being copied.
const PART: &str = ".part";
/// Held while a Lith process owns the folder; the system releases it if the process dies.
const LOCK: &str = "lock";
/// Poll before the spare segments are usually needed by the replay buffer.
const POLL: Duration = Duration::from_millis(500);
/// Space left free in the clip folder beyond what joining the recording needs.
const MIN_FREE: u64 = 512 * 1024 * 1024;

pub struct Recording {
    pub started: Instant,
    /// When the recording was asked to end.
    stop: Arc<OnceLock<Instant>>,
    /// The last moments before the stop did not arrive in time.
    pub short: Arc<AtomicBool>,
    worker: Option<JoinHandle<io::Result<Vec<PathBuf>>>>,
}

impl Recording {
    pub(super) fn start(
        buffer: PathBuf,
        output: PathBuf,
        prefix: String,
        shared: Shared,
    ) -> io::Result<Self> {
        // What a full disk took out of an index is only known there. Free but for moments.
        let mut known = shared
            .gate
            .try_lock()
            .map_or_else(|_| Known::new(), |known| known.clone());
        let last = finished(&buffer, &mut known)?;
        let stop = Arc::new(OnceLock::new());
        let stopping = stop.clone();
        let short = Arc::new(AtomicBool::new(false));
        let shortened = short.clone();
        let worker = thread::Builder::new()
            .name("lith-recording".into())
            .spawn(move || {
                collect(
                    &buffer, &output, &prefix, &shared, &stopping, &shortened, last,
                )
            })?;
        Ok(Self {
            started: Instant::now(),
            stop,
            short,
            worker: Some(worker),
        })
    }

    /// Ask the recording to end after the segment being written now.
    pub fn request_stop(&self) {
        let _ = self.stop.set(Instant::now());
    }

    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Wait for the clips. A capture size change splits a recording into several.
    pub fn finish(mut self) -> io::Result<Vec<PathBuf>> {
        self.request_stop();
        self.worker.take().map_or_else(
            || Ok(Vec::new()),
            |worker| match worker.join() {
                Ok(result) => result,
                Err(_) => Err(io::Error::other("Recording stopped unexpectedly")),
            },
        )
    }
}

/// The newest segment that is finished now, with the index of its run: it is replay, not recording.
/// Looked up before the collector starts, because another can finish until it has its turn, and
/// without waiting for a save that lists segments.
fn finished(buffer: &Path, known: &mut Known) -> io::Result<Option<(PathBuf, u32)>> {
    let listed = all_segments(buffer, known)?
        .pop()
        .and_then(|(_, run, name, _)| Some((run, segment_number(&name)?)));
    // A full disk can leave the index empty. All files but the one being written are finished, too.
    let run = segment_indexes(buffer)?.pop().map(|(_, run)| run);
    let written = run.zip(next_segment(buffer)?.checked_sub(2));
    Ok(match (listed, written) {
        (Some(listed), Some(written)) if listed.1 >= written.1 => Some(listed),
        (listed, None) => listed,
        (_, written) => written,
    })
}

struct Folder {
    path: PathBuf,
    series: u32,
    lock: File,
}

fn collect(
    buffer: &Path,
    output: &Path,
    prefix: &str,
    shared: &Shared,
    stop: &OnceLock<Instant>,
    short: &AtomicBool,
    mut last: Option<(PathBuf, u32)>,
) -> io::Result<Vec<PathBuf>> {
    let mut folders: Vec<Folder> = Vec::new();
    let mut staged = 0;
    let mut deadline = None;
    'recording: loop {
        // Read before copying, so the final segments of a stopped recorder are still collected.
        let ended = shared.done.load(Ordering::Acquire);
        // Also before: what is listed below then reaches the moment of the request.
        let covered = stop
            .get()
            .is_some_and(|moment| shared.covers(buffer, *moment));
        let now = Instant::now();
        if stop.get().is_some() || ended {
            deadline.get_or_insert(now + Duration::from_secs(5));
        }
        let expired = deadline.is_some_and(|deadline| now >= deadline);
        let segments = {
            let mut known = shared.gate.lock().unwrap();
            all_segments(buffer, &mut known).and_then(|segments| {
                // Open files stay readable after pruning.
                segments
                    .into_iter()
                    .filter_map(|(series, run, name, duration)| {
                        let number = segment_number(&name)?;
                        if last.as_ref().is_some_and(|(_, last)| number <= *last) {
                            return None;
                        }
                        Some(match File::open(buffer.join(&name)) {
                            Ok(file) => Ok((Some(file), series, run, name, number, duration)),
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                Ok((None, series, run, name, number, duration))
                            }
                            Err(error) => Err(error),
                        })
                    })
                    .collect::<io::Result<Vec<_>>>()
            })
        };
        let segments = match segments {
            Ok(segments) => segments,
            // Keep the staged footage if the buffer disappears.
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => {
                if expired {
                    *shared.warning.lock().unwrap() = Some(format!(
                        "Recording may be incomplete: could not read the replay buffer: {error}"
                    ));
                    break;
                }
                thread::sleep(POLL);
                continue;
            }
        };
        for (source, series, run, name, number, duration) in segments {
            if source.is_none()
                || last.as_ref().is_some_and(|(previous_run, previous)| {
                    *previous_run == run && number > previous.saturating_add(1)
                })
            {
                *shared.warning.lock().unwrap() = Some(
                    "Part of the recording is missing: the replay buffer pruned footage before it could be copied.".into(),
                );
            }
            last = Some((run, number));
            let Some(mut source) = source else {
                continue;
            };
            // Joining writes a second copy while the first still exists.
            let size = source.metadata()?.len();
            let needed = staged + size * 2 + MIN_FREE;
            if crate::platform::free_space(output).is_some_and(|free| free < needed) {
                *shared.warning.lock().unwrap() =
                    Some("Recording stopped: the clip folder is almost full.".into());
                break 'recording;
            }
            if folders.last().is_none_or(|folder| folder.series != series) {
                let tracks = shared
                    .report
                    .lock()
                    .unwrap()
                    .audio_tracks
                    .get(&series)
                    .cloned();
                folders.push(create_folder(output, series, &tracks.unwrap_or_default())?);
            }
            if let Some(folder) = folders.last() {
                // Recovery trusts a file with the name of a segment.
                let part = folder.path.join(format!("{name}{PART}"));
                let mut target = File::create_new(&part)?;
                io::copy(&mut source, &mut target)?;
                target.sync_data()?;
                drop(target);
                fs::rename(&part, folder.path.join(&name))?;
                staged += size;
                // Listed only once complete, so recovery never sees a partial segment.
                writeln!(
                    OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open(folder.path.join(INDEX))?,
                    "{name},{duration:.6}"
                )?;
            }
        }
        if expired && !ended && !covered {
            short.store(true, Ordering::Relaxed);
        }
        if ended || expired || covered {
            break;
        }
        thread::sleep(POLL);
    }
    let mut clips = Vec::new();
    for folder in folders {
        clips.push(join(&folder.path, folder.lock, output, prefix)?);
    }
    if clips.is_empty() {
        return Err(io::Error::other("Nothing was recorded"));
    }
    Ok(clips)
}

fn create_folder(output: &Path, series: u32, tracks: &[String]) -> io::Result<Folder> {
    // It may have been removed since recording began.
    fs::create_dir_all(output)?;
    for nonce in 0..1000 {
        let path = output.join(format!("{PREFIX}{}-{nonce}", std::process::id()));
        match crate::platform::private_dir_builder().create(&path) {
            Ok(()) => {
                let lock = File::create_new(path.join(LOCK))?;
                lock.try_lock().map_err(io::Error::other)?;
                fs::write(path.join(TRACKS), tracks.join("\n"))?;
                return Ok(Folder { path, series, lock });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("Could not create a recording folder"))
}

/// Segments listed in a recording folder. Names and file types are checked before any use.
fn listed(folder: &Path, index: &str) -> io::Result<Vec<(PathBuf, f64)>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "Invalid recording folder");
    fs::read_to_string(folder.join(index))?
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| {
            let (name, duration) = line.trim_end().split_once(',').ok_or_else(invalid)?;
            if !super::is_segment_name(name) {
                return Err(invalid());
            }
            let duration = duration.parse::<f64>().map_err(|_| invalid())?;
            Ok((folder.join(name), duration))
        })
        .collect()
}

/// Join a locked recording folder into a clip, then remove the files Lith put there.
fn join(folder: &Path, lock: File, output: &Path, prefix: &str) -> io::Result<PathBuf> {
    let clip = export(folder, &listed(folder, INDEX)?, output, prefix)?;
    if fs::rename(folder.join(INDEX), folder.join(DONE)).is_ok() {
        clean(folder, lock);
    }
    Ok(clip)
}

/// Whole segments that the index does not name, because a power cut emptied or shortened it.
fn unlisted(folder: &Path, listed: &[(PathBuf, f64)]) -> io::Result<Vec<(PathBuf, f64)>> {
    let number = |path: &Path| segment_number(path.file_name()?.to_str()?);
    let last = listed.last().and_then(|(path, _)| number(path));
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(super::is_segment_name)
            && number(&path) > last
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files
        .into_iter()
        // One that was still being copied is not whole.
        .take_while(|path| intact(path, true).unwrap_or(false))
        .map_while(|path| Some((super::probe_duration(&path)?, path)))
        .map(|(duration, path)| (path, duration))
        .collect())
}

/// Join what an interrupted recording left. A power cut can damage its last segments; everything
/// before them becomes a clip and the folder is kept.
fn rescue(
    folder: &Path,
    lock: File,
    output: &Path,
    prefix: &str,
) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let mut segments = match listed(folder, INDEX) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        segments => segments?,
    };
    let found = unlisted(folder, &segments)?;
    if !found.is_empty() {
        segments.extend(found);
        let mut index = String::new();
        for (path, duration) in &segments {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            index += &format!("{name},{duration:.6}\n");
        }
        let beside = folder.join("index.new");
        fs::write(&beside, index)?;
        fs::rename(&beside, folder.join(INDEX))?;
    }
    // What was written in the last minutes may not have reached the disk.
    let recent = segments.len().saturating_sub(100);
    let intact = segments
        .iter()
        .enumerate()
        .take_while(|(index, (path, _))| intact(path, *index >= recent).unwrap_or(false))
        .count();
    if intact == segments.len() || intact == 0 {
        return Ok((join(folder, lock, output, prefix)?, None));
    }
    segments.truncate(intact);
    let clip = export(folder, &segments, output, prefix)?;
    // Without its index the folder is not recovered a second time.
    fs::rename(folder.join(INDEX), folder.join(DAMAGED))?;
    Ok((clip, Some(folder.to_owned())))
}

/// Whether a segment is whole. After a power cut a file can have its full length and hold zeros.
fn intact(path: &Path, thorough: bool) -> io::Result<bool> {
    let file = fs::symlink_metadata(path)?;
    if !file.is_file() || file.len() == 0 || file.len() % 188 != 0 {
        return Ok(false);
    }
    if !thorough {
        return Ok(true);
    }
    let mut segment = io::BufReader::new(File::open(path)?);
    let mut packet = [0; 188];
    for _ in 0..file.len() / 188 {
        segment.read_exact(&mut packet)?;
        if packet[0] != 0x47 {
            return Ok(false);
        }
    }
    Ok(true)
}

fn export(
    folder: &Path,
    segments: &[(PathBuf, f64)],
    output: &Path,
    prefix: &str,
) -> io::Result<PathBuf> {
    let regular = |path: &Path| fs::symlink_metadata(path).is_ok_and(|file| file.is_file());
    if !segments.iter().all(|(path, _)| regular(path)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A recorded segment is missing",
        ));
    }
    let tracks = fs::read_to_string(folder.join(TRACKS))?
        .lines()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    export_segments(folder, segments, output, prefix, &tracks)
}

/// Remove an exported recording. Only files Lith wrote are deleted, the list last.
fn clean(folder: &Path, lock: File) {
    let Ok(segments) = listed(folder, DONE) else {
        return;
    };
    for (path, _) in &segments {
        let _ = fs::remove_file(path);
    }
    // What was being copied when the last Lith ended is listed nowhere.
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(PART))
            .is_some_and(super::is_segment_name)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    for name in [TRACKS, DONE] {
        let _ = fs::remove_file(folder.join(name));
    }
    drop(lock);
    let _ = fs::remove_file(folder.join(LOCK));
    // Fails, and keeps the folder, if anything else is in it.
    let _ = fs::remove_dir(folder);
}

/// Recording folders belong to this user and nobody else can write to them.
fn owned(folder: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(folder) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return false;
        }
    }
    metadata.is_dir()
}

/// Join recordings that a Lith process left in the clip folder when it died. Each clip comes with
/// the folder that still holds damaged footage, if any.
pub fn recover(output: &Path, prefix: &str) -> Vec<Result<(PathBuf, Option<PathBuf>), String>> {
    let Ok(entries) = fs::read_dir(output) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(PREFIX))
        .map(|entry| entry.path())
        .filter(|folder| fs::symlink_metadata(folder).is_ok_and(|entry| entry.is_dir()))
        .filter_map(|folder| {
            if !owned(&folder) {
                return Some(Err(format!(
                    "{} can be changed by other users, so Lith left it alone",
                    folder.display()
                )));
            }
            let lock = OpenOptions::new()
                .write(true)
                .open(folder.join(LOCK))
                .ok()?;
            // Another recording or recovery owns this folder.
            lock.try_lock().ok()?;
            if folder.join(DONE).exists() {
                clean(&folder, lock);
                return None;
            }
            if folder.join(DAMAGED).exists() {
                return None;
            }
            // Nothing was recorded yet.
            if !folder.join(INDEX).exists()
                && unlisted(&folder, &[]).is_ok_and(|segments| segments.is_empty())
            {
                return None;
            }
            Some(
                rescue(&folder, lock, output, prefix)
                    .map_err(|error| format!("{}: {error}", folder.display())),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_index_does_not_put_older_footage_into_a_recording() {
        let dir = std::env::temp_dir().join(format!("lith-finished-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let index = dir.join("segments-000000-000000.csv");
        fs::write(&index, "").unwrap();
        let mut known = Known::new();
        assert_eq!(finished(&dir, &mut known).unwrap(), None);
        // Two are finished and the third is being written.
        for number in 0..3 {
            fs::write(dir.join(format!("seg_{number:09}.ts")), b"footage").unwrap();
        }
        let rows = [
            "",
            "seg_000000000.ts,0,2\n",
            "seg_000000000.ts,0,2\nseg_000000001.ts,2,4\n",
        ];
        for rows in rows {
            fs::write(&index, rows).unwrap();
            let last = finished(&dir, &mut known).unwrap();
            assert_eq!(last, Some((index.clone(), 1)));
        }
        // The index is emptied again, and the disk is too full for a new segment.
        fs::write(&index, "").unwrap();
        fs::remove_file(dir.join("seg_000000002.ts")).unwrap();
        let last = finished(&dir, &mut known).unwrap();
        assert_eq!(last, Some((index.clone(), 1)));
        fs::remove_dir_all(dir).unwrap();
    }
}
