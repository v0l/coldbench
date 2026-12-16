//! Logging: one place that decides where the log goes, what level it runs at, and what shape a
//! line has.
//!
//! The app writes through the `tracing` facade and `tracing-subscriber`, the same pair the rest of
//! this suite uses. The file is written by `logroller`, which rotates by size and keeps a count,
//! and `tracing-appender` makes that writer non blocking: no line is formatted, rotated or written
//! by hand here. What is chosen is the shape of the log, where it lives and how much is kept.
//!
//! The level is read from `COLD_BENCH_LOG` or `RUST_LOG` at start, then from `log_level` in the
//! settings store, so `coldbench log level debug` or `coldbench config set log_level debug` changes
//! what the next run writes without opening the window. A running window can be changed with
//! [`set_level`], which is what `log level` does when the app is open.
//!
//! What is logged is chosen in `crate::redact`: keys, transactions and device replies go out cut.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt, reload};

/// Where the level was set to, at run time, by [`set_level`].
static LEVEL: AtomicU8 = AtomicU8::new(2);

/// The handle that changes what a running log reports, set by [`init`].
static HANDLE: OnceLock<Option<reload::Handle<EnvFilter, tracing_subscriber::Registry>>> = OnceLock::new();

/// How big a log file may get before it is rolled, and how many are kept. A wallet run writes a
/// few kilobytes an hour: a sync, a payment and the prompts around them, so two mebibytes is a
/// long time and ten of them is a folder small enough to copy off the machine.
const FILE_MB: u64 = 2;
const FILE_KEEP: u64 = 10;

fn to_level(n: u8) -> LevelFilter {
    match n {
        0 => LevelFilter::ERROR,
        1 => LevelFilter::WARN,
        2 => LevelFilter::INFO,
        3 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    }
}

fn from_level(l: LevelFilter) -> u8 {
    match l {
        LevelFilter::ERROR => 0,
        LevelFilter::WARN => 1,
        LevelFilter::INFO => 2,
        LevelFilter::DEBUG => 3,
        _ => 4,
    }
}

/// The level the running log is at.
pub fn level() -> LevelFilter {
    to_level(LEVEL.load(Ordering::Relaxed))
}

/// Change the level of the running log, so a window that is open follows it at once.
pub fn set_level(l: LevelFilter) {
    LEVEL.store(from_level(l), Ordering::Relaxed);
    if let Some(handle) = HANDLE.get().and_then(|h| h.as_ref()) {
        let _ = handle.reload(EnvFilter::new(l.to_string()));
    }
}

/// The folder the log lives in, inside the wallet folder.
pub fn log_dir(dir: &Path) -> PathBuf {
    dir.join("log")
}

/// The file being written now: the rolling appender names its files `coldbench.log`, `coldbench.log.1`
/// and so on, newest first.
pub fn log_file(dir: &Path) -> PathBuf {
    log_dir(dir).join("coldbench.log")
}

/// Every log file there is, oldest first, the one being written last.
pub fn log_files(dir: &Path) -> Vec<PathBuf> {
    let d = log_dir(dir);
    let Ok(entries) = std::fs::read_dir(&d) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("coldbench.log")))
        .collect();
    out.sort_by_key(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        name.rsplit_once('.').map(|(_, n)| n.parse::<u32>().unwrap_or(0)).unwrap_or(0)
    });
    out.reverse();
    out
}

/// Start logging: the console always, the rotating file when `dir` can be written to.
///
/// `COLD_BENCH_LOG` picks the level and which modules report, `RUST_LOG` is added to it for the
/// libraries' own modules, and `store_level` is what the settings asked for when neither is set.
/// Returns the file being written, when there is one.
pub fn init(dir: &Path, store_level: Option<LevelFilter>) -> Option<PathBuf> {
    let env = std::env::var("COLD_BENCH_LOG").ok();
    let mut filter = match (&env, store_level) {
        (Some(e), _) => EnvFilter::try_from(e.as_str()).unwrap_or_else(|e| {
            eprintln!("COLD_BENCH_LOG: {e}");
            EnvFilter::new("info")
        }),
        (None, Some(l)) => EnvFilter::new(l.to_string()),
        (None, None) => EnvFilter::new("info"),
    };
    if let Ok(r) = std::env::var("RUST_LOG") {
        filter = match r.parse() {
            Ok(d) => filter.add_directive(d),
            Err(e) => {
                eprintln!("RUST_LOG: {e}");
                filter
            }
        };
    }
    let (filter_layer, handle) = reload::Layer::new(filter);
    let console = fmt::layer()
        .with_ansi(true)
        .with_writer(std::io::stderr)
        .with_timer(fmt::time::SystemTime)
        .compact()
        .with_filter(filter_layer);
    let path = match rolling(dir) {
        Some((writer, path)) => {
            let file = fmt::layer().with_ansi(false).with_writer(writer).with_timer(fmt::time::SystemTime).compact();
            tracing_subscriber::registry().with(console).with(file).init();
            Some(path)
        }
        None => {
            tracing_subscriber::registry().with(console).init();
            None
        }
    };
    let _ = HANDLE.set(Some(handle));
    tracing_log::LogTracer::init().ok();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!(
            where_at = %panic_place(info),
            message = %panic_message(info),
            backtrace = %backtrace,
            "the app panicked"
        );
        previous(info);
    }));
    path
}

fn rolling(dir: &Path) -> Option<(tracing_appender::non_blocking::NonBlocking, PathBuf)> {
    std::fs::create_dir_all(log_dir(dir)).ok()?;
    let appender = logroller::LogRollerBuilder::new(log_dir(dir), log_file(dir))
        .rotation(logroller::Rotation::SizeBased(logroller::RotationSize::MB(FILE_MB)))
        .max_keep_files(FILE_KEEP)
        .build()
        .ok()?;
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    std::mem::forget(_guard);
    Some((writer, log_file(dir)))
}

fn panic_place(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_else(|| "unknown".to_string())
}

fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        return (*s).to_string();
    }
    if let Some(s) = payload.downcast_ref::<String>() {
        return s.clone();
    }
    "a panic".to_string()
}

/// A job that takes time: its name, and how long it took when it is done. The duration is what
/// this writes, so a slow scan or a slow device is visible in the log without a stopwatch.
pub struct Took {
    name: &'static str,
    started: std::time::Instant,
}

impl Took {
    pub fn new(name: &'static str) -> Took {
        tracing::debug!(job = name, "starting");
        Took { name, started: std::time::Instant::now() }
    }

    pub fn done(self, detail: impl std::fmt::Display) {
        tracing::info!(job = self.name, took_ms = self.started.elapsed().as_millis() as u64, "{detail}");
    }

    pub fn failed(self, why: &str) {
        tracing::warn!(job = self.name, took_ms = self.started.elapsed().as_millis() as u64, why = %crate::redact::text(why), "failed");
    }
}

/// The lines of the startup block: what this build is, where it keeps things, and what it found.
pub fn startup(dir: &Path, log: Option<&Path>, wallets: usize, locked: usize) {
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        revision = revision(),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        dir = %dir.display(),
        log = log.map(|p| p.display().to_string()).unwrap_or_else(|| "console only".to_string()),
        level = level().to_string(),
        wallets,
        locked,
        devices = hww::enumerate().len(),
        "started"
    );
}

/// The revision this build came from: `COLD_BENCH_REVISION` when a build sets it, else unknown.
fn revision() -> String {
    std::env::var("COLD_BENCH_REVISION").unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> PathBuf {
        let p = std::env::temp_dir().join(format!("cb-log-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn the_log_files_are_found_newest_first() {
        let d = sandbox();
        std::fs::create_dir_all(log_dir(&d)).unwrap();
        for n in ["coldbench.log", "coldbench.log.2", "coldbench.log.1", "other.txt"] {
            std::fs::write(log_dir(&d).join(n), b"x").unwrap();
        }
        let found = log_files(&d);
        let names: Vec<String> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["coldbench.log.2", "coldbench.log.1", "coldbench.log"], "{names:?}");
        assert_eq!(log_file(&d), log_dir(&d).join("coldbench.log"));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn the_log_folder_holds_what_is_written_there() {
        let d = sandbox();
        std::fs::create_dir_all(log_dir(&d)).unwrap();
        std::fs::write(log_dir(&d).join("coldbench.log"), b"x").unwrap();
        assert_eq!(log_files(&d).len(), 1);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_level_round_trips() {
        for l in [LevelFilter::ERROR, LevelFilter::WARN, LevelFilter::INFO, LevelFilter::DEBUG, LevelFilter::TRACE] {
            assert_eq!(to_level(from_level(l)), l);
        }
        assert_eq!(to_level(200), LevelFilter::TRACE);
    }

    #[test]
    fn a_job_logs_its_duration() {
        let t = Took::new("test job");
        std::thread::sleep(std::time::Duration::from_millis(20));
        t.done("all good");
        let t2 = Took::new("test job");
        t2.failed("no device found");
    }
}