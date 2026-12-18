use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer, fmt, reload};

static LEVEL: AtomicU8 = AtomicU8::new(2);

static HANDLE: OnceLock<Option<reload::Handle<EnvFilter, tracing_subscriber::Registry>>> =
    OnceLock::new();

const MEASURED: &str = "burst.bytes";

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

pub fn level() -> LevelFilter {
    to_level(LEVEL.load(Ordering::Relaxed))
}

pub fn parse_level(s: &str) -> Option<LevelFilter> {
    s.parse().ok()
}

pub fn set_level(l: LevelFilter) {
    LEVEL.store(from_level(l), Ordering::Relaxed);
    if let Some(handle) = HANDLE.get().and_then(|h| h.as_ref()) {
        let _ = handle.reload(EnvFilter::new(l.to_string()));
    }
}

pub fn log_dir(dir: &Path) -> PathBuf {
    dir.join("log")
}

pub fn log_file(dir: &Path) -> PathBuf {
    log_dir(dir).join("coldbench.log")
}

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

pub fn init(dir: &Path, store_level: Option<LevelFilter>) -> Option<PathBuf> {
    let store = crate::store::Store::open(dir);
    let level = store_level
        .or_else(|| store.settings().log_level.as_deref().and_then(crate::logging::parse_level));
    let keep = store.settings().log_keep.max(1) as u64;
    let mut filter = match (std::env::var("COLD_BENCH_LOG").ok(), level) {
        (Some(e), _) => EnvFilter::try_new(e.as_str()).unwrap_or_else(|e| {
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
    let path = match rolling(dir, keep) {
        Some((writer, path)) => {
            let file = fmt::layer()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(writer))
                .with_timer(fmt::time::SystemTime)
                .compact();
            tracing_subscriber::registry().with(console).with(file).init();
            Some(path)
        }
        None => {
            tracing_subscriber::registry().with(console).init();
            None
        }
    };
    let _ = HANDLE.set(Some(handle));
    crash_hook();
    path
}

fn rolling(dir: &Path, keep: u64) -> Option<(logroller::LogRoller, PathBuf)> {
    std::fs::create_dir_all(log_dir(dir)).ok()?;
    let keep = keep_override().unwrap_or(keep);
    let appender = logroller::LogRollerBuilder::new(log_dir(dir), log_file(dir))
        .rotation(logroller::Rotation::SizeBased(logroller::RotationSize::Bytes(roll_at_bytes(
            dir,
        ))))
        .max_keep_files(keep)
        .build()
        .ok()?;
    Some((appender, log_file(dir)))
}

pub fn measure(dir: &Path) -> u64 {
    log_files(dir)
        .iter()
        .map(|f| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0))
        .max()
        .unwrap_or(0)
}

pub fn roll_at_bytes(dir: &Path) -> u64 {
    let block = block_size(log_dir(dir));
    match measured(dir).or_else(burst_override) {
        Some(n) => n.next_multiple_of(block).max(block),
        None => block,
    }
}

#[cfg(unix)]
pub fn block_size(p: PathBuf) -> u64 {
    std::fs::metadata(p).ok().and_then(|m| stat_blksize(&m)).filter(|b| *b > 0).unwrap_or(4096)
}

#[cfg(target_os = "linux")]
fn stat_blksize(m: &std::fs::Metadata) -> Option<u64> {
    Some(std::os::linux::fs::MetadataExt::st_blksize(m))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn stat_blksize(_: &std::fs::Metadata) -> Option<u64> {
    None
}

#[cfg(not(unix))]
pub fn block_size(_: PathBuf) -> u64 {
    4096
}

fn read_number(dir: &Path, file: &str) -> Option<u64> {
    std::fs::read_to_string(log_dir(dir).join(file)).ok().and_then(|t| t.trim().parse::<u64>().ok())
}

pub fn measured(dir: &Path) -> Option<u64> {
    read_number(dir, MEASURED)
}

pub fn remember(dir: &Path, bytes: u64) -> std::io::Result<()> {
    std::fs::create_dir_all(log_dir(dir))?;
    std::fs::write(log_dir(dir).join(MEASURED), format!("{bytes}\n"))
}

fn read_setting(key: &str) -> Option<u64> {
    std::env::var(key).ok().and_then(|v| v.trim().parse::<u64>().ok())
}

pub fn burst_override() -> Option<u64> {
    read_setting("COLD_BENCH_BURST")
}

pub fn keep_override() -> Option<u64> {
    read_setting("COLD_BENCH_KEEP")
}

fn crash_hook() {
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
}

fn panic_place(info: &std::panic::PanicHookInfo<'_>) -> String {
    info.location()
        .map(|l| format!("{}:{}", l.file(), l.line()))
        .unwrap_or_else(|| "unknown".to_string())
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
        tracing::info!(
            job = self.name,
            took_ms = self.started.elapsed().as_millis() as u64,
            "{detail}"
        );
    }

    pub fn failed(self, why: &str) {
        tracing::warn!(job = self.name, took_ms = self.started.elapsed().as_millis() as u64, why = %crate::redact::text(why), "failed");
    }
}

pub fn startup(
    dir: &Path,
    log: Option<&Path>,
    wallets: usize,
    locked: usize,
    settings: &crate::Settings,
) {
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
        unit = settings.unit.word(),
        fiat = settings.fiat.as_deref().unwrap_or("off"),
        parallel = settings.parallel,
        worth = settings.worth,
        spread = settings.spread,
        log_keep = settings.log_keep,
        "started"
    );
}

fn revision() -> String {
    std::env::var("COLD_BENCH_REVISION").unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
pub fn capture(level: LevelFilter, lines: &[String]) -> String {
    let out = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = out.clone();
    struct Guard(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
    impl std::io::Write for Guard {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let text = String::from_utf8_lossy(buf);
            self.0.lock().unwrap().extend(text.lines().map(str::to_string));
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (filter_layer, _handle) = reload::Layer::new(EnvFilter::new(level.to_string()));
    let console = fmt::layer()
        .with_ansi(false)
        .with_writer(move || Guard(std::sync::Arc::clone(&sink)))
        .compact()
        .with_filter(filter_layer);
    let _guard = tracing_subscriber::registry().with(console).set_default();
    for l in lines {
        tracing::info!("{l}");
    }
    out.lock().unwrap().join("\n")
}

#[cfg(test)]
fn unique() -> u64 {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed) * 1_000_003 + std::process::id() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> PathBuf {
        let p = std::env::temp_dir().join(format!("cb-log-{}", unique()));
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
        let names: Vec<String> =
            found.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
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
        for l in [
            LevelFilter::ERROR,
            LevelFilter::WARN,
            LevelFilter::INFO,
            LevelFilter::DEBUG,
            LevelFilter::TRACE,
        ] {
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

    #[test]
    fn the_startup_block_says_what_was_read() {
        let d = sandbox();
        startup(&d, None, 2, 1, &crate::Settings::default());
        std::fs::remove_dir_all(&d).ok();
    }
}
