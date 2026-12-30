//! Tells Android how long each frame may take to encode and how long it took, with the
//! Performance Hint API, so that the system can choose the core clocks (NDK, Android 13+).
//!
//! SVT-AV2 makes its own threads, and neither it nor the SDK passes on their ids or the time of
//! a frame. The linker therefore routes the SDK's calls into SVT-AV2 through the `__wrap_`
//! functions here (`--wrap` in build.rs). Where the phone has no support, they only pass the
//! calls on.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::frame_times::{FramesInEncoder, Reports};

const SUMMARY_EVERY: Duration = Duration::from_secs(10);

static FPS: AtomicU32 = AtomicU32::new(30);

/// The rate that frames come at. Counts for encoders that start after this.
pub fn set_frame_rate(fps: u32) {
    FPS.store(fps.clamp(5, 60), Ordering::Relaxed);
}

/// The functions of `android/performance_hint.h`. Looked up at run time, as the app also runs on
/// versions of Android without them.
struct Api {
    manager: *mut c_void,
    create: unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void,
    report: unsafe extern "C" fn(*mut c_void, i64) -> c_int,
    close: unsafe extern "C" fn(*mut c_void),
    /// Android 16 and later
    workload_reset: Option<NotifyWorkload>,
    /// Android 15 and later
    split_times: Option<SplitTimes>,
}

/// Session, CPU, GPU, and a name for the hint.
type NotifyWorkload = unsafe extern "C" fn(*mut c_void, bool, bool, *const c_char) -> c_int;

/// The functions that report the time on the CPU and on the GPU separately.
struct SplitTimes {
    create: unsafe extern "C" fn() -> *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
    set_start: unsafe extern "C" fn(*mut c_void, i64),
    set_total: unsafe extern "C" fn(*mut c_void, i64),
    set_cpu: unsafe extern "C" fn(*mut c_void, i64),
    set_gpu: unsafe extern "C" fn(*mut c_void, i64),
    report: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
}

impl SplitTimes {
    fn find() -> Option<Self> {
        type Set = unsafe extern "C" fn(*mut c_void, i64);
        // SAFETY: the types are those of the NDK header.
        unsafe {
            let set = |name| {
                symbol(name)
                    .ok()
                    .map(|found| std::mem::transmute::<*mut c_void, Set>(found))
            };
            Some(Self {
                create: std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> *mut c_void>(
                    symbol(c"AWorkDuration_create").ok()?,
                ),
                release: std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(
                    symbol(c"AWorkDuration_release").ok()?,
                ),
                set_start: set(c"AWorkDuration_setWorkPeriodStartTimestampNanos")?,
                set_total: set(c"AWorkDuration_setActualTotalDurationNanos")?,
                set_cpu: set(c"AWorkDuration_setActualCpuDurationNanos")?,
                set_gpu: set(c"AWorkDuration_setActualGpuDurationNanos")?,
                report: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
                >(
                    symbol(c"APerformanceHint_reportActualWorkDuration2").ok()?
                ),
            })
        }
    }

    /// The encoder runs only on the CPU, so the whole time is CPU time.
    fn send(&self, session: *mut c_void, time: i64) -> c_int {
        // SAFETY: the object lives until `release`, and Android copies it during the call.
        unsafe {
            let times = (self.create)();
            (self.set_start)(times, (monotonic_now() - time).max(1));
            (self.set_total)(times, time);
            (self.set_cpu)(times, time);
            (self.set_gpu)(times, 0);
            let error = (self.report)(session, times);
            (self.release)(times);
            error
        }
    }
}

/// The clock that Android wants for the start of a frame, in nanoseconds.
fn monotonic_now() -> i64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: only writes to `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64
}

// SAFETY: Android's manager is one object for the whole process, for use from any thread.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

impl Api {
    fn find() -> Result<Self, String> {
        // SAFETY: the types are those of the NDK header.
        unsafe {
            let get_manager: unsafe extern "C" fn() -> *mut c_void =
                std::mem::transmute(symbol(c"APerformanceHint_getManager")?);
            let create = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void,
            >(symbol(c"APerformanceHint_createSession")?);
            let report = std::mem::transmute::<
                *mut c_void,
                unsafe extern "C" fn(*mut c_void, i64) -> c_int,
            >(symbol(c"APerformanceHint_reportActualWorkDuration")?);
            let close = std::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut c_void)>(
                symbol(c"APerformanceHint_closeSession")?,
            );
            let manager = get_manager();
            if manager.is_null() {
                return Err("Android has no performance hint service".into());
            }
            supported(manager)?;
            let workload_reset = symbol(c"APerformanceHint_notifyWorkloadReset")
                .ok()
                .map(|found| std::mem::transmute::<*mut c_void, NotifyWorkload>(found));
            if workload_reset.is_none() {
                log::info!("Load hints off: they need Android 16 or later");
            }
            let split_times = SplitTimes::find();
            log::info!(
                "Separate CPU and GPU times {}",
                if split_times.is_some() {
                    "on"
                } else {
                    "off: they need Android 15 or later"
                }
            );
            Ok(Self {
                manager,
                create,
                report,
                close,
                workload_reset,
                split_times,
            })
        }
    }

    /// `None` where the phone has no support. The reason goes to the log once.
    fn get() -> Option<&'static Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            Self::find()
                .map_err(|why| log::info!("Performance hints off: {why}"))
                .ok()
        })
        .as_ref()
    }
}

/// Android 16 has a function for this, but its emulator image answers no while it gives sessions.
/// So the older sign, the update rate, counts as well.
///
/// # Safety
/// `manager` is the one that Android returned.
unsafe fn supported(manager: *mut c_void) -> Result<(), String> {
    const SESSIONS: c_int = 0;
    if let Ok(found) = symbol(c"APerformanceHint_isFeatureSupported") {
        let is_supported: unsafe extern "C" fn(c_int) -> bool = std::mem::transmute(found);
        if is_supported(SESSIONS) {
            return Ok(());
        }
    }
    let update_rate: unsafe extern "C" fn(*mut c_void) -> i64 =
        std::mem::transmute(symbol(c"APerformanceHint_getPreferredUpdateRateNanos")?);
    let rate = update_rate(manager);
    if rate > 0 {
        Ok(())
    } else {
        Err(format!(
            "this phone does not support them (update rate {rate})"
        ))
    }
}

fn symbol(name: &CStr) -> Result<*mut c_void, String> {
    // SAFETY: a lookup by name in the libraries that are loaded; libandroid.so is one of them.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr() as *const c_char) };
    if found.is_null() {
        Err("they need Android 13 or later".into())
    } else {
        Ok(found)
    }
}

/// The hint session of one encoder.
struct Session {
    api: &'static Api,
    handle: *mut c_void,
    target: Duration,
    frames: FramesInEncoder,
    reports: Reports,
    summary_at: Instant,
    failure_logged: bool,
    started: bool,
}

// SAFETY: used only under the lock of `sessions`.
unsafe impl Send for Session {}

impl Session {
    fn start(api: &'static Api, threads: &[i32]) -> Option<Self> {
        let target = Duration::from_secs(1) / FPS.load(Ordering::Relaxed);
        // SAFETY: the list is only read during the call.
        let handle = unsafe {
            (api.create)(
                api.manager,
                threads.as_ptr(),
                threads.len(),
                target.as_nanos() as i64,
            )
        };
        if handle.is_null() {
            static LOGGED: AtomicBool = AtomicBool::new(false);
            if !LOGGED.swap(true, Ordering::Relaxed) {
                log::warn!(
                    "Performance hints off: Android refused a session for {} encoder threads",
                    threads.len()
                );
            }
            return None;
        }
        log::info!(
            "Performance hints on: {} encoder threads, {:.1} ms per frame",
            threads.len(),
            target.as_secs_f64() * 1000.0
        );
        Some(Self {
            api,
            handle,
            target,
            frames: FramesInEncoder::default(),
            reports: Reports::default(),
            summary_at: Instant::now() + SUMMARY_EVERY,
            failure_logged: false,
            started: false,
        })
    }

    fn picture(&mut self, now: Instant) {
        if !self.started {
            self.started = true;
            self.announce_load();
        }
        self.frames.sent(now);
    }

    /// The video starts, or its size changed and it has a new encoder: what the system learned
    /// about the load before no longer holds.
    fn announce_load(&self) {
        let Some(workload_reset) = self.api.workload_reset else {
            return;
        };
        // SAFETY: the session is open until `drop`, and the name is only read during the call.
        let error = unsafe { workload_reset(self.handle, true, false, c"new encoder".as_ptr()) };
        if error == 0 {
            log::info!("Load hint sent: new encoder");
        } else {
            log::warn!("Load hint refused (error {error})");
        }
    }

    fn packet(&mut self, now: Instant) {
        let Some(time) = self.frames.received(now) else {
            return;
        };
        let nanos = time.as_nanos().max(1) as i64;
        let error = match &self.api.split_times {
            Some(split) => split.send(self.handle, nanos),
            // SAFETY: the session is open until `drop`.
            None => unsafe { (self.api.report)(self.handle, nanos) },
        };
        if error != 0 && !self.failure_logged {
            self.failure_logged = true;
            log::warn!("Performance hints: Android did not take a frame time (error {error})");
        }
        self.reports.add(time, self.target, error == 0);
        if now >= self.summary_at {
            self.summary_at = now + SUMMARY_EVERY;
            self.log_summary();
        }
    }

    fn log_summary(&mut self) {
        if let Some(text) = std::mem::take(&mut self.reports).summary(self.target) {
            log::info!("Performance hints: {text}");
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.log_summary();
        // SAFETY: closed once.
        unsafe { (self.api.close)(self.handle) }
    }
}

/// By encoder.
fn sessions() -> &'static Mutex<HashMap<usize, Session>> {
    static SESSIONS: OnceLock<Mutex<HashMap<usize, Session>>> = OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

/// Threads of this process that have the same name as the calling one. A new thread gets the
/// name of the thread that started it, so this leaves out what the rest of the app starts.
fn threads_named_like_this() -> BTreeSet<i32> {
    let name = |path: std::path::PathBuf| std::fs::read(path.join("comm")).ok();
    let Some(own) = name("/proc/thread-self".into()) else {
        return BTreeSet::new();
    };
    std::fs::read_dir("/proc/self/task")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|task| name(task.path()).as_ref() == Some(&own))
        .filter_map(|task| task.file_name().to_str()?.parse().ok())
        .collect()
}

extern "C" {
    fn __real_svt_av2_enc_init(encoder: *mut c_void) -> c_int;
    fn __real_svt_av2_enc_deinit(encoder: *mut c_void) -> c_int;
    fn __real_svt_av2_enc_send_picture(encoder: *mut c_void, picture: *mut c_void) -> c_int;
    fn __real_svt_av2_enc_get_packet(
        encoder: *mut c_void,
        packet: *mut *mut c_void,
        all_sent: u8,
    ) -> c_int;
}

/// SVT-AV2 starts its threads in this call.
#[no_mangle]
unsafe extern "C" fn __wrap_svt_av2_enc_init(encoder: *mut c_void) -> c_int {
    let Some(api) = Api::get() else {
        return __real_svt_av2_enc_init(encoder);
    };
    let before = threads_named_like_this();
    let error = __real_svt_av2_enc_init(encoder);
    if error == 0 {
        let mut threads: Vec<i32> = threads_named_like_this()
            .difference(&before)
            .copied()
            .collect();
        // This thread copies the pictures into the encoder
        threads.push(libc::gettid());
        if let Some(session) = Session::start(api, &threads) {
            sessions().lock().insert(encoder as usize, session);
        }
    }
    error
}

#[no_mangle]
unsafe extern "C" fn __wrap_svt_av2_enc_deinit(encoder: *mut c_void) -> c_int {
    // Before the threads end
    drop(sessions().lock().remove(&(encoder as usize)));
    __real_svt_av2_enc_deinit(encoder)
}

#[no_mangle]
unsafe extern "C" fn __wrap_svt_av2_enc_send_picture(
    encoder: *mut c_void,
    picture: *mut c_void,
) -> c_int {
    // Counted before the call, as the packet can be there before it returns
    if let Some(session) = sessions().lock().get_mut(&(encoder as usize)) {
        session.picture(Instant::now());
    }
    let error = __real_svt_av2_enc_send_picture(encoder, picture);
    if error != 0 {
        if let Some(session) = sessions().lock().get_mut(&(encoder as usize)) {
            session.frames.refused();
        }
    }
    error
}

/// Can wait for a packet, so without the lock.
#[no_mangle]
unsafe extern "C" fn __wrap_svt_av2_enc_get_packet(
    encoder: *mut c_void,
    packet: *mut *mut c_void,
    all_sent: u8,
) -> c_int {
    let error = __real_svt_av2_enc_get_packet(encoder, packet, all_sent);
    if error == 0 && !(*packet).is_null() {
        if let Some(session) = sessions().lock().get_mut(&(encoder as usize)) {
            session.packet(Instant::now());
        }
    }
    error
}
