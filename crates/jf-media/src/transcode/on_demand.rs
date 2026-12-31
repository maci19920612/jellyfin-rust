//! HLS sessions that stream a whole item: the playlist lists every segment from the start, and
//! the session makes them on demand. Its job runs from the segment the player asked for; a
//! request for one the job isn't about to make starts it again there, in the same session.

use super::whole::{delete_unfinished, keyframe_index_sync, run_whole_hls_sync, KeyframeIndex, WholeJob};
use super::*;
use crate::hls_timeline::HlsTimeline;

/// A segment this many after the one the job makes now is waited for. For a later one, starting
/// again there is faster.
const WORTH_WAITING_FOR: u64 = 3;
/// How long a request waits for its segment.
const SEGMENT_WAIT: Duration = Duration::from_secs(30);
/// How often it looks for it.
const SEGMENT_POLL: Duration = Duration::from_millis(50);

/// How far the job of a session has got. Shared with whatever runs the job.
#[derive(Debug)]
pub(crate) struct RunProgress {
    /// The first segment the job has not finished.
    next: AtomicU64,
    ended: AtomicBool,
}

impl RunProgress {
    fn starting_at(segment: u64) -> Arc<Self> {
        Arc::new(Self {
            next: AtomicU64::new(segment),
            ended: AtomicBool::new(false),
        })
    }

    pub(crate) fn finished(&self, segment: u64) {
        self.next.fetch_max(segment.saturating_add(1), Ordering::SeqCst);
    }

    /// The job makes no more segments.
    pub(crate) fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
    }

    /// Whether the job makes `segment` soon, if it isn't there yet.
    fn makes(&self, segment: u64) -> bool {
        let next = self.next.load(Ordering::SeqCst);
        !self.ended.load(Ordering::SeqCst) && (next..=next.saturating_add(WORTH_WAITING_FOR)).contains(&segment)
    }
}

/// Ends a [`RunProgress`] when dropped, however the job ends.
struct EndOnDrop(Arc<RunProgress>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// What a session that streams a whole item has besides its job.
pub(super) struct WholeItem {
    timeline: Arc<HlsTimeline>,
    params: HlsParams,
    /// The job, which may have ended. `None` before the first one, and in a session that rests.
    run: Option<Arc<RunProgress>>,
    /// Counts the jobs, so that of several requests only one starts the next.
    runs: u64,
    /// The segment the player asked for last.
    pub(super) position: u64,
}

impl ActiveTranscode {
    /// Whether the session has been stopped for being idle but may go on, see [`Self::rest`].
    pub(super) fn rests(&self) -> bool {
        self.whole.as_ref().is_some_and(|whole| whole.run.is_none())
    }

    /// Stops the job and frees its slot, but keeps the session, which goes on when its player
    /// asks for a segment. Returns false for a session that can't: the one of a playlist that is
    /// written as the job goes.
    pub(super) fn rest(&mut self) -> bool {
        let Some(whole) = &mut self.whole else {
            return false;
        };
        whole.run = None;
        whole.runs += 1;
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.kill();
        }
        self.slot.release();
        true
    }
}

/// What a request for a segment does next.
enum Step {
    Ready(PathBuf),
    Wait,
    /// Start a job, if this many have been started so far.
    Start(u64),
}

impl TranscodeManager {
    /// Opens play session `play_session_id` as a stream of the whole item, `duration_secs` long,
    /// or finds it open, and starts its job at `start_secs`. Returns where its segments are, for
    /// the playlist. `None` if the item has no usable duration, or if the session is one whose
    /// playlist is written as its job goes: see [`Self::ensure_hls_session_for`].
    pub async fn open_whole_item(
        &self,
        play_session_id: &str,
        who: &SessionRequester<'_>,
        input_path: &Path,
        params: &HlsParams,
        duration_secs: f64,
        start_secs: f64,
    ) -> Result<Option<Arc<HlsTimeline>>, TranscodeError> {
        if !is_valid_session_id(play_session_id) {
            return Err(TranscodeError::SessionNotFound);
        }
        let segment_secs = f64::from(params.segment_seconds);
        let Some(regular) = HlsTimeline::regular(duration_secs, segment_secs) else {
            return Ok(None);
        };
        if self.remove_if_failed(play_session_id).await {
            return Err(TranscodeError::JobFailed);
        }
        if let Some(open) = self.opened(play_session_id, who).await? {
            return Ok(open);
        }
        // A picture of another size or bitrate is encoded: no need to look at the file.
        let index = if params.max_height.is_some() || params.force_video_transcode {
            KeyframeIndex::default()
        } else {
            read_keyframe_index(input_path, params).await.unwrap_or_else(|e| {
                warn!(session = play_session_id, error = %e, "could not read the keyframes of a video; encoding it");
                KeyframeIndex::default()
            })
        };
        let at_keyframes = index
            .copies_video
            .then(|| HlsTimeline::from_keyframes(&index.keyframes, duration_secs, segment_secs))
            .flatten();
        // Copied video whose list of keyframes has long holes would have no picture for as long
        // after a seek.
        let copies_video = index.copies_video && (at_keyframes.is_some() || !index.indexed);
        let mut params = params.clone();
        params.force_video_transcode |= !copies_video;
        let timeline = at_keyframes.unwrap_or(regular);
        debug!(
            session = play_session_id,
            copies_video,
            keyframes = index.keyframes.len(),
            segments = timeline.segment_count(),
            "opened an HLS stream of a whole item"
        );
        let first = timeline.segment_at(start_secs);
        let timeline = Arc::new(timeline);
        {
            let mut sessions = self.sessions.lock().await;
            if let Some(open) = sessions.get(play_session_id) {
                // Another request was faster.
                open.admits(who).map_err(TranscodeError::Denied)?;
                return Ok(open.whole.as_ref().map(|w| w.timeline.clone()));
            }
            let dir = self.base_dir.join(play_session_id);
            let mut active = ActiveTranscode::new(dir, who.user_id, who.item_id);
            active.whole = Some(WholeItem {
                timeline: timeline.clone(),
                params,
                run: None,
                runs: 0,
                position: first,
            });
            sessions.insert(play_session_id.to_string(), active);
        }
        if let Err(e) = self.start_run(play_session_id, input_path, first, 0).await {
            self.stop_session(play_session_id).await;
            return Err(e);
        }
        Ok(Some(timeline))
    }

    /// Whether session `id` exists and streams a whole item.
    pub async fn streams_whole_item(&self, id: &str) -> bool {
        self.sessions.lock().await.get(id).is_some_and(|active| active.whole.is_some())
    }

    /// The timeline of session `id` if it is open: the inner `None` if it doesn't stream a whole
    /// item.
    async fn opened(
        &self,
        id: &str,
        who: &SessionRequester<'_>,
    ) -> Result<Option<Option<Arc<HlsTimeline>>>, TranscodeError> {
        match self.sessions.lock().await.get(id) {
            Some(active) => {
                active.admits(who).map_err(TranscodeError::Denied)?;
                Ok(Some(active.whole.as_ref().map(|w| w.timeline.clone())))
            }
            None => Ok(None),
        }
    }

    /// The file of segment `index` of a session that streams a whole item, once it is made. Starts
    /// the session's job there if it isn't about to make it. `None` if the session is no such one,
    /// or doesn't exist.
    pub async fn whole_item_segment(
        &self,
        play_session_id: &str,
        input_path: &Path,
        index: u64,
    ) -> Result<Option<PathBuf>, TranscodeError> {
        let deadline = Instant::now() + SEGMENT_WAIT;
        let mut started = false;
        let mut asked = false;
        loop {
            if self.remove_if_failed(play_session_id).await {
                return Err(TranscodeError::JobFailed);
            }
            let step = {
                let mut sessions = self.sessions.lock().await;
                let Some(active) = sessions.get_mut(play_session_id) else {
                    // Stopped while this request waited.
                    return if asked { Err(TranscodeError::SessionNotFound) } else { Ok(None) };
                };
                let Some(step) = active.want_segment(index, !asked)? else {
                    return Ok(None);
                };
                step
            };
            asked = true;
            match step {
                Step::Ready(path) => return Ok(Some(path)),
                // Its own job ended without it, which another try wouldn't change.
                Step::Start(_) if started => return Err(TranscodeError::SegmentNotFound),
                Step::Start(runs) => {
                    started = self.start_run(play_session_id, input_path, index, runs).await?;
                }
                Step::Wait => {}
            }
            if Instant::now() >= deadline {
                return Err(TranscodeError::PlaylistTimeout);
            }
            tokio::time::sleep(SEGMENT_POLL).await;
        }
    }

    /// [`Self::start_run_now`] in a task of its own: a request that goes away meanwhile must not
    /// leave a session behind that waits for a job nobody started.
    async fn start_run(
        &self,
        id: &str,
        input_path: &Path,
        first: u64,
        runs: u64,
    ) -> Result<bool, TranscodeError> {
        let (manager, id, input) = (self.clone(), id.to_string(), input_path.to_path_buf());
        tokio::spawn(async move { manager.start_run_now(&id, input, first, runs).await })
            .await
            .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?
    }

    /// Ends the session's job and starts one at segment `first`, which takes over its slot. Does
    /// nothing and returns false if another job was started after the first `runs`.
    async fn start_run_now(
        &self,
        id: &str,
        input: PathBuf,
        first: u64,
        runs: u64,
    ) -> Result<bool, TranscodeError> {
        let (job, slot, owner) = {
            let mut sessions = self.sessions.lock().await;
            let active = sessions.get_mut(id).ok_or(TranscodeError::SessionNotFound)?;
            let owner = active.owner_user_id.clone();
            let Some((job, slot)) = active.begin_run(input, first, runs)? else {
                return Ok(false);
            };
            (job, slot, owner)
        };
        let slot = match slot {
            Some(slot) => slot,
            None => match self.take_slot(&owner, StreamKind::Transcode).await {
                Ok(slot) => slot,
                Err(e) => {
                    // The next request may try again.
                    job.progress.end();
                    return Err(e);
                }
            },
        };
        job.slot.hold(slot);
        if job.cancel.load(Ordering::SeqCst) {
            // Stopped, or started again elsewhere, while it waited for the slot.
            job.slot.release();
            return Ok(false);
        }
        info!(session = id, segment = first, hwaccel = ?job.params.hwaccel, "starting native libav HLS transcode of a whole item");
        self.spawn_run(id, job).await;
        Ok(true)
    }

    async fn spawn_run(&self, id: &str, job: NewRun) {
        let NewRun {
            input,
            out_dir,
            params,
            whole,
            cancel,
            failed,
            client_segment,
            segment_requested,
            slot,
            progress,
        } = job;
        let slot = ReleaseOnDrop(slot);
        let Some(exe) = crate::worker::worker_executable() else {
            let pacer = HlsPacer::new(&client_segment, self.limits.max_ahead_segments);
            let device = self.hwaccel_device.clone();
            let session = id.to_string();
            tokio::task::spawn_blocking(move || {
                // Dropped in reverse: a failure is known before the job counts as ended.
                let _ended = EndOnDrop(progress.clone());
                let _slot = slot;
                let made = run_whole_hls_sync(
                    &input,
                    &out_dir,
                    &params,
                    device.as_deref(),
                    &whole,
                    &cancel,
                    &pacer,
                    &mut |segment| progress.finished(segment),
                );
                if let Err(e) = made
                    && !cancel.load(Ordering::SeqCst)
                {
                    failed.store(true, Ordering::SeqCst);
                    error!(session, error = %e, "native libav HLS transcode failed");
                }
            });
            return;
        };
        let request = WorkerRequest::Hls {
            input,
            out_dir,
            params,
            hwaccel_device: self.hwaccel_device.clone(),
            max_ahead_segments: self.limits.max_ahead_segments,
            whole: Some(whole),
        };
        let hls_job = HlsJob {
            session: id.to_string(),
            cancel: cancel.clone(),
            failed: failed.clone(),
            client_segment,
            segment_requested,
            slot,
            progress: Some(progress.clone()),
        };
        match crate::worker::spawn_hls(&exe, request, hls_job).await {
            Ok(process) => self.attach_worker(id, &cancel, process).await,
            Err(e) => {
                failed.store(true, Ordering::SeqCst);
                progress.end();
                error!(session = id, error = %e, "could not start the HLS media worker");
            }
        }
    }
}

/// Whether a job that starts at `segment` soon makes `position` too.
fn near(segment: u64, position: u64) -> bool {
    (segment..=segment.saturating_add(WORTH_WAITING_FOR)).contains(&position)
}

/// Everything a job that was just entered in its session needs to start.
struct NewRun {
    input: PathBuf,
    out_dir: PathBuf,
    params: HlsParams,
    whole: WholeJob,
    cancel: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    client_segment: Arc<AtomicU64>,
    segment_requested: Arc<Notify>,
    slot: SharedSlot,
    progress: Arc<RunProgress>,
}

impl ActiveTranscode {
    /// What a request for segment `index` does now. `None` if the session doesn't stream a whole
    /// item. `first_time` is set when the request arrives.
    fn want_segment(&mut self, index: u64, first_time: bool) -> Result<Option<Step>, TranscodeError> {
        let Some(whole) = &mut self.whole else {
            return Ok(None);
        };
        if index >= whole.timeline.segment_count() {
            return Err(TranscodeError::SegmentNotFound);
        }
        self.last_accessed = Instant::now();
        if first_time {
            whole.position = index;
        }
        // Before looking for the file: a job that ends meanwhile has written it.
        let made_soon = whole.run.as_ref().is_some_and(|run| run.makes(index));
        let path = hls_segment_path(&self.dir, index);
        let ready = path.exists();
        if let Some(run) = &whole.run
            && (made_soon || (ready && index < run.next.load(Ordering::SeqCst)))
        {
            // The job may go on. A segment an earlier job made far ahead of it is no reason to.
            self.client_segment.fetch_max(index, Ordering::SeqCst);
            self.segment_requested.notify_one();
        }
        Ok(Some(match () {
            () if ready => Step::Ready(path),
            () if made_soon => Step::Wait,
            // The player has asked for another part since, and gave this request up: a job for it
            // would take the player's away. Not if that part comes right after: it asks for a few
            // at once, and a job that starts here makes them all.
            () if !near(index, whole.position) => return Err(TranscodeError::Superseded),
            () => Step::Start(whole.runs),
        }))
    }

    /// Ends the job and enters a new one that starts at segment `first`, with the slot of the old
    /// one if it still had it. `None` if there have been more than `runs` jobs.
    fn begin_run(
        &mut self,
        input: PathBuf,
        first: u64,
        runs: u64,
    ) -> Result<Option<(NewRun, Option<TranscodeSlot>)>, TranscodeError> {
        let Some(whole) = &mut self.whole else {
            return Err(TranscodeError::SessionNotFound);
        };
        if whole.runs != runs {
            return Ok(None);
        }
        std::fs::create_dir_all(&self.dir)?;
        whole.runs += 1;
        let progress = RunProgress::starting_at(first);
        whole.run = Some(progress.clone());
        // The old job keeps its own handles: nothing it still does reaches the new one.
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.kill();
        }
        // Not left to the new job: by the time it starts, a newer one may have replaced it.
        delete_unfinished(&self.dir)?;
        let slot = self.slot.take();
        self.cancel = Arc::default();
        self.failed = Arc::default();
        self.client_segment = Arc::new(AtomicU64::new(first));
        self.segment_requested = Arc::default();
        self.slot = SharedSlot::default();
        let job = NewRun {
            input,
            out_dir: self.dir.clone(),
            params: whole.params.clone(),
            whole: WholeJob {
                timeline: (*whole.timeline).clone(),
                first_segment: first,
            },
            cancel: self.cancel.clone(),
            failed: self.failed.clone(),
            client_segment: self.client_segment.clone(),
            segment_requested: self.segment_requested.clone(),
            slot: self.slot.clone(),
            progress,
        };
        Ok(Some((job, slot)))
    }
}

async fn read_keyframe_index(input: &Path, params: &HlsParams) -> Result<KeyframeIndex, TranscodeError> {
    let (path, params) = (input.to_path_buf(), params.clone());
    if let Some(exe) = crate::worker::worker_executable() {
        let request = WorkerRequest::KeyframeIndex { path, params };
        return crate::worker::run_for_result(&exe, request)
            .await
            .map_err(TranscodeError::Ffmpeg);
    }
    tokio::task::spawn_blocking(move || keyframe_index_sync(&path, &params))
        .await
        .map_err(|e| TranscodeError::Ffmpeg(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcode::tests::{limits_test_dir, make_clip, segment_count, wait_for};

    /// A manager with `limits` and a clip of `CLIP_SECS`, whose 4 s segments start at a multiple
    /// of 4 s, copied or encoded.
    struct Fixture {
        dir: PathBuf,
        clip: PathBuf,
        mgr: TranscodeManager,
    }

    const CLIP_SECS: u32 = 120;
    const LAST: u64 = 29;

    impl Fixture {
        fn new(name: &str, limits: TranscodeLimits) -> Self {
            let dir = limits_test_dir(name);
            let clip = dir.join("clip.mkv");
            make_clip(&clip, CLIP_SECS, 50);
            let mgr = TranscodeManager::with_limits(dir.join("hls"), HwAccel::None, limits);
            Self { dir, clip, mgr }
        }

        async fn open(&self, sid: &str, start_secs: f64) -> Result<Option<Arc<HlsTimeline>>, TranscodeError> {
            let who = SessionRequester {
                user_id: "userA",
                item_id: "item1",
                any_owner: false,
            };
            let params = HlsParams {
                max_height: None,
                ..HlsParams::default()
            };
            self.mgr
                .open_whole_item(sid, &who, &self.clip, &params, f64::from(CLIP_SECS), start_secs)
                .await
        }

        async fn segment(&self, sid: &str, index: u64) -> Result<Option<PathBuf>, TranscodeError> {
            self.mgr.whole_item_segment(sid, &self.clip, index).await
        }

        /// Asks for a segment that has to come.
        async fn fetch(&self, sid: &str, index: u64) -> PathBuf {
            let path = self.segment(sid, index).await.unwrap_or_else(|e| panic!("{index}: {e}"));
            let path = path.expect("the session");
            assert!(path.is_file(), "{index}");
            path
        }

        fn files(&self, sid: &str) -> usize {
            segment_count(&self.mgr.base_dir.join(sid))
        }

        /// How many jobs session `sid` has had.
        async fn runs(&self, sid: &str) -> u64 {
            self.mgr.sessions.lock().await[sid].whole.as_ref().unwrap().runs
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_seek_moves_the_job_and_keeps_the_session_and_its_slot() {
        let limits = TranscodeLimits {
            max_ahead_segments: 2,
            ..Default::default()
        };
        let f = Fixture::new("whole-seek", limits);
        let timeline = f.open("s1", 0.0).await.unwrap().expect("a timeline");
        assert_eq!(timeline.segment_count(), LAST + 1);
        f.fetch("s1", 0).await;
        f.fetch("s1", 1).await;
        assert_eq!(f.runs("s1").await, 1, "one job makes segments that follow each other");

        // Ahead of what is made, behind it again, and to the end.
        for index in [20, 10, LAST] {
            f.fetch("s1", index).await;
        }
        assert_eq!(f.runs("s1").await, 4);
        // Still there from before.
        f.fetch("s1", 1).await;
        f.fetch("s1", 20).await;
        assert_eq!(f.runs("s1").await, 4);
        assert!(f.mgr.usage("userA").transcodes.running <= 1);

        // The job that starts at 10 is held back there, wherever the player was before.
        f.fetch("s1", 9).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(f.files("s1") < 20, "{} segments made", f.files("s1"));

        assert!(f.mgr.stop_session("s1").await);
        assert_eq!(f.mgr.usage("userA").transcodes.running, 0);
        assert!(!f.mgr.base_dir.join("s1").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stream_that_resumes_starts_its_job_there() {
        let f = Fixture::new("whole-resume", TranscodeLimits::default());
        f.open("s1", 81.0).await.unwrap().expect("a timeline");
        f.fetch("s1", 20).await;
        assert_eq!(f.runs("s1").await, 1);
        assert!(!hls_segment_path(&f.mgr.base_dir.join("s1"), 0).exists());
        // The playlist again, as another request of the same player.
        f.open("s1", 0.0).await.unwrap().expect("the same timeline");
        assert_eq!(f.runs("s1").await, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn seeks_in_quick_succession_leave_one_job() {
        let f = Arc::new(Fixture::new("whole-scrub", TranscodeLimits::default()));
        f.open("s1", 0.0).await.unwrap();
        let mut asked = Vec::new();
        for index in [25, 5, 18, 9, 28, 14] {
            let f = f.clone();
            asked.push(tokio::spawn(async move { f.segment("s1", index).await }));
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let mut answers = Vec::new();
        for answer in asked {
            answers.push(answer.await.unwrap());
        }
        let last = answers.pop().unwrap();
        assert!(matches!(last, Ok(Some(_))), "{last:?}");
        // A request the player gave up may fail, but takes nothing from the last one.
        for answer in answers {
            assert!(matches!(answer, Ok(Some(_)) | Err(TranscodeError::Superseded)), "{answer:?}");
        }
        assert!(f.runs("s1").await <= 7);
        assert!(f.mgr.usage("userA").transcodes.running <= 1);
        f.mgr.stop_session("s1").await;
        assert_eq!(f.mgr.usage("userA").transcodes.running, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_the_player_gave_up_never_takes_the_job_back() {
        let f = Fixture::new("whole-given-up", TranscodeLimits::default());
        f.open("s1", 0.0).await.unwrap();
        // Two requests found that a job has to start; that of the newer one comes second.
        let ask = async |index, first_time| {
            let mut sessions = f.mgr.sessions.lock().await;
            sessions.get_mut("s1").unwrap().want_segment(index, first_time)
        };
        let Ok(Some(Step::Start(runs))) = ask(12, true).await else { panic!("no start") };
        assert!(matches!(ask(25, true).await, Ok(Some(Step::Start(_)))));
        assert!(f.mgr.start_run("s1", &f.clip, 12, runs).await.unwrap());
        assert!(!f.mgr.start_run("s1", &f.clip, 25, runs).await.unwrap(), "one of them starts it");
        // The newer one may still start its own, and the older one then has to give up.
        let Ok(Some(Step::Start(runs))) = ask(25, false).await else { panic!("no start") };
        assert!(f.mgr.start_run("s1", &f.clip, 25, runs).await.unwrap());
        let given_up = ask(5, false).await.map(|_| ());
        assert!(matches!(given_up, Err(TranscodeError::Superseded)), "{given_up:?}");
        f.fetch("s1", 25).await;
        assert_eq!(f.runs("s1").await, 3);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_session_rests_and_goes_on_after_a_long_pause() {
        let limits = TranscodeLimits {
            max_ahead_segments: 2,
            ..Default::default()
        };
        let f = Fixture::new("whole-rest", limits);
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 3).await;
        assert_eq!(f.mgr.usage("userA").transcodes.running, 1);

        assert_eq!(f.mgr.reap_idle_sessions(Duration::ZERO).await, 1);
        assert_eq!(f.mgr.usage("userA").transcodes.running, 0, "a session that rests holds no slot");
        assert_eq!(f.files("s1"), 0);
        // It is stopped once, not every time the reaper looks.
        assert_eq!(f.mgr.reap_idle_sessions(Duration::ZERO).await, 0);

        f.fetch("s1", 4).await;
        assert_eq!(f.mgr.usage("userA").transcodes.running, 1);

        // Its player has left: nothing brings it back.
        f.mgr.stop_session("s1").await;
        assert!(matches!(f.segment("s1", 5).await, Ok(None)));
        assert_eq!(f.mgr.usage("userA").transcodes.running, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_whose_player_never_comes_back_is_forgotten() {
        let f = Fixture::new("whole-forget", TranscodeLimits::default());
        f.open("rests", 0.0).await.unwrap();
        f.mgr.reap_idle_sessions(Duration::ZERO).await;
        f.open("plays", 0.0).await.unwrap();
        let mut sessions = f.mgr.sessions.lock().await;
        reaper::forget_resting(&mut sessions, Instant::now());
        assert_eq!(sessions.len(), 2);
        let much_later = Instant::now() + reaper::REST_FOR + Duration::from_secs(1);
        reaper::forget_resting(&mut sessions, much_later);
        assert_eq!(sessions.keys().collect::<Vec<_>>(), ["plays"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_idle_session_gives_its_slot_to_a_new_one_and_goes_on_later() {
        let limits = TranscodeLimits {
            per_user: 1,
            max_ahead_segments: 1,
            evict_idle_after: Duration::from_millis(300),
            slot_wait: Duration::from_secs(5),
            ..Default::default()
        };
        let f = Fixture::new("whole-evict", limits);
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
        f.open("s2", 0.0).await.unwrap();
        f.fetch("s2", 0).await;
        assert_eq!(f.files("s1"), 0);
        assert_eq!(f.mgr.usage("userA").transcodes.running, 1);
        // The first player plays on once the second is idle.
        f.fetch("s1", 1).await;
        assert_eq!(f.mgr.usage("userA").transcodes.running, 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_server_refuses_a_stream_and_keeps_nothing_of_it() {
        let limits = TranscodeLimits {
            per_user: 1,
            max_ahead_segments: 1,
            slot_wait: Duration::from_millis(100),
            ..Default::default()
        };
        let f = Fixture::new("whole-busy", limits);
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
        let refused = f.open("s2", 0.0).await;
        assert!(matches!(refused, Err(TranscodeError::Busy(l)) if l.per_user), "{refused:?}");
        assert!(!f.mgr.streams_whole_item("s2").await);
        assert!(!f.mgr.base_dir.join("s2").exists());
        f.fetch("s1", 1).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn segments_deleted_for_space_are_made_again() {
        let limits = TranscodeLimits {
            max_dir_bytes: 1,
            max_ahead_segments: 1,
            ..Default::default()
        };
        let f = Fixture::new("whole-cap", limits);
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
        f.fetch("s1", LAST).await;
        f.mgr.enforce_dir_cap().await;
        let dir = f.mgr.base_dir.join("s1");
        assert!(!hls_segment_path(&dir, 0).exists(), "far behind the player");
        assert!(hls_segment_path(&dir, LAST).exists());

        // Back at the start, what lies far ahead goes as well.
        f.fetch("s1", 0).await;
        f.mgr.enforce_dir_cap().await;
        assert!(hls_segment_path(&dir, 0).exists());
        assert!(!hls_segment_path(&dir, LAST).exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_that_fails_ends_the_session() {
        let f = Fixture::new("whole-fail", TranscodeLimits::default());
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
        std::fs::write(&f.clip, b"no video any more").unwrap();
        let failed = f.segment("s1", LAST).await;
        assert!(matches!(failed, Err(TranscodeError::JobFailed)), "{failed:?}");
        assert!(matches!(f.segment("s1", LAST).await, Ok(None)));
        wait_for("the slot", Duration::from_secs(5), || {
            f.mgr.usage("userA").transcodes.running == 0
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_known_segments_of_the_owners_session_are_served() {
        let f = Fixture::new("whole-access", TranscodeLimits::default());
        f.open("s1", 0.0).await.unwrap();
        let beyond = f.segment("s1", LAST + 1).await;
        assert!(matches!(beyond, Err(TranscodeError::SegmentNotFound)), "{beyond:?}");
        assert!(matches!(f.segment("unknown", 0).await, Ok(None)));

        let other = SessionRequester {
            user_id: "userB",
            item_id: "item1",
            any_owner: false,
        };
        let opened = f
            .mgr
            .open_whole_item("s1", &other, &f.clip, &HlsParams::default(), 120.0, 0.0)
            .await;
        assert!(matches!(opened, Err(TranscodeError::Denied(SessionDenied::OtherUser))), "{opened:?}");
        // Without a duration there is no list of segments to give.
        let unknown = f
            .mgr
            .open_whole_item("s2", &other, &f.clip, &HlsParams::default(), 0.0, 0.0)
            .await;
        assert!(matches!(unknown, Ok(None)), "{unknown:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_job_clears_what_a_killed_one_left() {
        let f = Fixture::new("whole-left", TranscodeLimits::default());
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
        let left = f.mgr.base_dir.join("s1/.killed.part");
        std::fs::write(&left, b"half a segment").unwrap();
        f.fetch("s1", 25).await;
        assert!(!left.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copied_video_with_too_few_keyframes_is_encoded() {
        let mut f = Fixture::new("whole-few-keys", TranscodeLimits::default());
        f.clip = crate::transcode::whole::tests::make_clip_with(&f.dir, "few.mkv", "0,35");
        f.open("s1", 21.0).await.unwrap().expect("a timeline");
        f.fetch("s1", 5).await;
        let made = crate::transcode::whole::tests::read(&f.mgr.base_dir.join("s1"), 5);
        assert!(made.starts_with_keyframe);
        assert_eq!(made.video.len(), 100, "a picture for all of its 4 s");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_index_that_cannot_be_read_does_not_refuse_the_stream() {
        let mut f = Fixture::new("whole-no-index", TranscodeLimits::default());
        let clip = std::mem::replace(&mut f.clip, f.dir.join("away.mkv"));
        let timeline = f.open("s1", 0.0).await.expect("the playlist").expect("a timeline");
        assert_eq!(timeline.segment_count(), LAST + 1);
        let encodes = f.mgr.sessions.lock().await["s1"].whole.as_ref().unwrap().params.force_video_transcode;
        assert!(encodes, "nobody knows where copied video could be cut");
        // The storage is back. The first job may have failed on it: the player starts over then.
        std::fs::rename(clip, &f.clip).unwrap();
        f.mgr.stop_session("s1").await;
        f.open("s1", 0.0).await.unwrap();
        f.fetch("s1", 0).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_just_behind_the_latest_gets_its_segment() {
        let f = Fixture::new("whole-parallel", TranscodeLimits::default());
        f.open("s1", 0.0).await.unwrap();
        let ask = async |index, first_time| {
            let mut sessions = f.mgr.sessions.lock().await;
            sessions.get_mut("s1").unwrap().want_segment(index, first_time)
        };
        // After a seek the player asks for two at once, and the job starts at the second one.
        let Ok(Some(Step::Start(runs))) = ask(15, true).await else { panic!("no start") };
        assert!(matches!(ask(16, true).await, Ok(Some(Step::Start(_)))));
        assert!(f.mgr.start_run("s1", &f.clip, 16, runs).await.unwrap());
        let Ok(Some(Step::Start(runs))) = ask(15, false).await else { panic!("given up") };
        assert!(f.mgr.start_run("s1", &f.clip, 15, runs).await.unwrap());
        // That takes nothing from the second one.
        assert!(matches!(ask(16, false).await, Ok(Some(Step::Wait | Step::Ready(_)))));
        for index in (3..LAST).rev().step_by(5) {
            let (first, second) = tokio::join!(f.segment("s1", index), f.segment("s1", index + 1));
            assert!(matches!(first, Ok(Some(_))), "{index}: {first:?}");
            assert!(matches!(second, Ok(Some(_))), "{index} + 1: {second:?}");
        }
    }
}
