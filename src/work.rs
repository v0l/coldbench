//! Work that waits: devices and servers. Each job runs on its own thread and reports through a
//! channel the UI drains every frame, so the window never blocks and a PIN prompt on a device can
//! be walked away from.

use crate::net::{Fees, Prices};
use bdk_wallet::KeychainKind;
use bdk_wallet::bitcoin::bip32::{DerivationPath, Fingerprint, Xpub};
use bdk_wallet::bitcoin::{Network, Psbt, Transaction, Txid};
use bdk_wallet::chain::spk_client::{FullScanRequest, FullScanResponse};
use hww::{Found, Info, Kind, Notice, Passphrase, Prompt, Script};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// A question for the person, answered by sending on the channel. Dropping it cancels.
pub enum Ask {
    PinMatrix(Sender<Option<String>>),
    Passphrase(Sender<Option<Passphrase>>),
}

pub enum Event {
    Notice(u64, Notice),
    Progress(u64, usize),
    Ask(u64, Ask),
    Done(u64, Outcome),
}

pub enum Outcome {
    Identified {
        info: Info,
        xpub: Xpub,
    },
    Address(String),
    Signed(Psbt),
    Message {
        address: String,
        signature: String,
    },
    Scanned(PathBuf, Box<FullScanResponse<KeychainKind>>, crate::net::Report),
    /// Addresses checked so far in a running sync.
    Progress(usize),
    Fees(Fees),
    Prices(Prices),
    Broadcast(Txid),
    Traced(Vec<crate::engine::analysis::Finding>),
    Devices(Vec<Found>),
    Cancelled,
    Failed(String),
}

/// What to do once the device is open and is the right one.
pub enum Op {
    /// Read the account key the wallet is made from.
    Identify {
        script: Script,
        account: u32,
    },
    Show {
        script: Script,
        path: DerivationPath,
    },
    Sign(Psbt),
    Message {
        script: Script,
        path: DerivationPath,
        address: String,
        text: String,
    },
}

#[derive(Clone)]
pub struct Hub {
    tx: Sender<Event>,
    ctx: egui::Context,
    rt: Arc<tokio::runtime::Runtime>,
    pins: crate::net::Pins,
    pin_file: Option<PathBuf>,
}

/// What a sync needs, gathered on the UI thread.
pub struct SyncJob {
    pub file: PathBuf,
    pub servers: Vec<crate::net::servers::Server>,
    pub network: Network,
    pub salt: Vec<u8>,
    pub parallel: usize,
    pub request: FullScanRequest<KeychainKind>,
    pub known: std::collections::HashSet<Txid>,
    pub anchored: std::collections::HashSet<(Txid, u32)>,
    pub floor: std::collections::BTreeMap<KeychainKind, u32>,
}

pub struct Inbox {
    rx: Receiver<Event>,
}

impl Inbox {
    pub fn drain(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

/// Both `ring` and `aws-lc-rs` are compiled in (Electrum asks for one, reqwest brings the other),
/// so rustls cannot pick a provider for code that does not choose, such as the HTTPS requests the
/// device libraries make. Choosing `ring` here is what lets those requests work at all.
pub fn use_ring() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// `pin_file` keeps the Electrum certificate pins between runs.
pub fn hub(ctx: &egui::Context, pin_file: Option<PathBuf>) -> (Hub, Inbox) {
    use_ring();
    let (tx, rx) = channel();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .thread_name("net")
        .build()
        .expect("a tokio runtime starts");
    let pins = load_pins(pin_file.as_deref());
    let hub = Hub { tx, ctx: ctx.clone(), rt: Arc::new(rt), pins, pin_file };
    (hub, Inbox { rx })
}

pub type Pins = Arc<Mutex<std::collections::HashMap<String, String>>>;

pub fn load_pins(file: Option<&Path>) -> Pins {
    let map: std::collections::HashMap<String, String> = file
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if !map.is_empty() {
        tracing::debug!(servers = map.len(), "the server pins were read");
    }
    Arc::new(Mutex::new(map))
}

pub fn save_pins(pins: &Pins, file: Option<&Path>) {
    let Some(f) = file else { return };
    let guard: MutexGuard<'_, std::collections::HashMap<String, String>> =
        pins.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(t) = serde_json::to_string_pretty(&*guard) else { return };
    if let Err(e) = std::fs::write(f, t) {
        tracing::warn!(why = %crate::redact::text(&e.to_string()), "the server pins could not be written");
    }
}

/// Set from the UI to give up on a running job.
#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct Link {
    id: u64,
    hub: Hub,
    cancel: Cancel,
}

impl Link {
    fn send(&self, e: Event) {
        let _ = self.hub.tx.send(e);
        self.hub.ctx.request_repaint();
    }

    fn wait<T>(&self, rx: Receiver<T>) -> Option<T> {
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(v) => return Some(v),
                Err(RecvTimeoutError::Timeout) if !self.cancel.is_cancelled() => {}
                Err(_) => return None,
            }
        }
    }
}

impl Prompt for Link {
    fn notify(&self, notice: Notice) {
        self.send(Event::Notice(self.id, notice));
    }

    fn pin_matrix(&self) -> Option<String> {
        let (tx, rx) = channel();
        self.send(Event::Ask(self.id, Ask::PinMatrix(tx)));
        self.wait(rx).flatten()
    }

    fn passphrase(&self) -> Option<Passphrase> {
        let (tx, rx) = channel();
        self.send(Event::Ask(self.id, Ask::Passphrase(tx)));
        self.wait(rx).flatten()
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

impl Hub {
    fn spawn(&self, id: u64, cancel: Cancel, job: impl FnOnce(&Link) -> Outcome + Send + 'static) {
        let link = Link { id, hub: self.clone(), cancel };
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&link)))
                .unwrap_or_else(|_| {
                    Outcome::Failed(
                        "something went wrong inside the app, see the terminal it was started from"
                            .into(),
                    )
                });
            link.send(Event::Done(id, outcome));
        });
    }

    pub fn scan_devices(&self, id: u64) {
        self.spawn(id, Cancel::default(), |_| {
            let t = crate::logging::Took::new("scan devices");
            let found = hww::enumerate();
            t.done(format!("{} device(s)", found.len()));
            Outcome::Devices(found)
        });
    }

    /// Find a device (the one given, or any of `kind`), open and unlock it, check it holds the
    /// wallet's keys when `expect` is set, and do `op` on it.
    #[allow(clippy::too_many_arguments)]
    pub fn device(
        &self,
        id: u64,
        cancel: Cancel,
        chosen: Option<Found>,
        kind: Option<Kind>,
        network: Network,
        expect: Option<Fingerprint>,
        op: Op,
    ) {
        self.spawn(id, cancel, move |link| {
            let t = crate::logging::Took::new(match &op {
                Op::Identify { .. } => "device identify",
                Op::Show { .. } => "device show address",
                Op::Sign(_) => "device sign",
                Op::Message { .. } => "device sign message",
            });
            let candidates: Vec<Found> = match chosen {
                Some(f) => vec![f],
                None => hww::enumerate_fresh().into_iter().filter(|f| Some(f.kind) == kind || kind.is_none()).collect(),
            };
            if candidates.is_empty() {
                let what = kind.map(|k| k.label()).unwrap_or("hardware wallet");
                t.failed(&format!("no {what} found"));
                return Outcome::Failed(format!("no {what} found, plug it in and try again"));
            }
            let mut wrong = Vec::new();
            for found in candidates {
                let mut signer = match hww::open(&found, network, link) {
                    Ok(s) => s,
                    Err(e) if e.is_cancel() => {
                        t.failed("cancelled");
                        return Outcome::Cancelled;
                    }
                    Err(e) => {
                        t.failed(&e.to_string());
                        return Outcome::Failed(e.to_string());
                    }
                };
                let info = signer.info();
                tracing::info!(
                    device = %crate::redact::device(info.kind.label(), &info.model, &info.firmware, &info.fingerprint.to_string(), info.label.as_deref()),
                    "the device is open"
                );
                let fp = info.fingerprint;
                if expect.is_some_and(|x| x != fp) {
                    wrong.push(fp.to_string());
                    continue;
                }
                let r = match &op {
                    Op::Identify { script, account } => {
                        let path = hww::account_path(*script, network, *account);
                        signer.xpub(&path, link).map(|x| Outcome::Identified { info: signer.info().clone(), xpub: x })
                    }
                    Op::Show { script, path } => signer.show_address(*script, path, link).map(Outcome::Address),
                    Op::Sign(psbt) => signer.sign_psbt(psbt.clone(), link).map(Outcome::Signed),
                    Op::Message { script, path, address, text } =>
                        signer.sign_message(*script, path, text, link).map(|signature| Outcome::Message { address: address.clone(), signature }),
                };
                return match r {
                    Ok(o) => {
                        match &o {
                            Outcome::Identified { info, xpub } => tracing::info!(device = %crate::redact::device(info.kind.label(), &info.model, &info.firmware, &info.fingerprint.to_string(), info.label.as_deref()), key = %crate::redact::xpub(xpub), "the wallet's key was read"),
                            Outcome::Signed(p) => tracing::info!(what = %crate::redact::psbt(p), "the device signed it"),
                            Outcome::Address(a) => tracing::info!(address = %crate::redact::text(a), "the address was shown on the device"),
                            Outcome::Message { signature, .. } => tracing::info!(signature = %crate::redact::text(signature), "the message was signed"),
                            _ => {}
                        }
                        t.done("done");
                        o
                    }
                    Err(e) if e.is_cancel() && link.cancel.is_cancelled() => {
                        t.failed("cancelled");
                        Outcome::Cancelled
                    }
                    Err(e) => {
                        t.failed(&e.to_string());
                        Outcome::Failed(e.to_string())
                    }
                };
            }
            t.failed("the device holds other keys");
            Outcome::Failed(format!(
                "the device plugged in holds other keys (fingerprint {}), this wallet was made with {}. If it uses a passphrase, check you entered the right one (or none)",
                wrong.join(", "),
                expect.map(|f| f.to_string()).unwrap_or_default()
            ))
        });
    }

    fn save_pins(&self) {
        crate::work::save_pins(&self.pins, self.pin_file.as_deref());
    }

    fn pool(
        &self,
        servers: Vec<crate::net::servers::Server>,
        network: Network,
        salt: &[u8],
        parallel: usize,
    ) -> Result<crate::net::Pool, String> {
        let r = self.rt.block_on(crate::net::Pool::connect(
            servers,
            network,
            salt,
            parallel,
            self.pins.clone(),
        ));
        self.save_pins();
        r
    }

    pub fn scan(&self, id: u64, job: SyncJob) {
        let hub = self.clone();
        self.spawn(id, Cancel::default(), move |link| {
            let t = crate::logging::Took::new("sync");
            let count = job.servers.len();
            let network_name = crate::engine::network_name(job.network);
            let pool = match hub.pool(job.servers, job.network, &job.salt, job.parallel) {
                Ok(p) => p,
                Err(e) => {
                    t.failed(&e);
                    return Outcome::Failed(e);
                }
            };
            tracing::info!(servers = count, network = %network_name, "the servers were reached");
            let progress = |n| link.send(Event::Progress(id, n));
            let r = hub.rt.block_on(pool.scan(
                job.request,
                crate::engine::GAP,
                job.known,
                job.anchored,
                job.floor,
                progress,
            ));
            let report = pool.report.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match r {
                Ok(r) => {
                    t.done(format!(
                        "{} addresses, {} with a proof, {} operators",
                        report.addresses,
                        report.verified,
                        report.spread.len()
                    ));
                    Outcome::Scanned(job.file, Box::new(r), report)
                }
                Err(e) => {
                    t.failed(&e);
                    Outcome::Failed(e)
                }
            }
        });
    }

    pub fn fees(&self, id: u64, servers: Vec<crate::net::servers::Server>, network: Network) {
        let hub = self.clone();
        self.spawn(id, Cancel::default(), move |_| {
            let t = crate::logging::Took::new("fees");
            let pool = match hub.pool(servers, network, b"fees", 4) {
                Ok(p) => p,
                Err(e) => {
                    t.failed(&e);
                    return Outcome::Failed(e);
                }
            };
            match hub.rt.block_on(pool.fees()) {
                Ok(f) => {
                    t.done(format!("{} sat/vB for the next block", f.fast));
                    Outcome::Fees(f)
                }
                Err(e) => {
                    t.failed(&e);
                    Outcome::Failed(e)
                }
            }
        });
    }

    pub fn trace(&self, id: u64, url: String, start: Vec<Txid>, hops: u32) {
        let hub = self.clone();
        self.spawn(id, Cancel::default(), move |_| {
            let remote = crate::net::trace::Remote::new(&url, hub.rt.handle().clone());
            match crate::net::trace::trace(&remote, &start, hops) {
                Ok(f) => Outcome::Traced(f),
                Err(e) => Outcome::Failed(e),
            }
        });
    }

    pub fn prices(&self, id: u64, servers: Vec<crate::net::servers::Server>) {
        let hub = self.clone();
        self.spawn(id, Cancel::default(), move |_| {
            match hub.rt.block_on(crate::net::prices(&servers)) {
                Ok(p) => Outcome::Prices(p),
                Err(e) => Outcome::Failed(e),
            }
        });
    }

    /// `hint` is the script of an input, so the transaction goes to the operator that already
    /// knows that address.
    #[allow(clippy::too_many_arguments)]
    pub fn broadcast(
        &self,
        id: u64,
        servers: Vec<crate::net::servers::Server>,
        network: Network,
        salt: Vec<u8>,
        tx: Transaction,
        hint: bdk_wallet::bitcoin::ScriptBuf,
    ) {
        let hub = self.clone();
        self.spawn(id, Cancel::default(), move |_| {
            let t = crate::logging::Took::new("broadcast");
            let pool = match hub.pool(servers, network, &salt, 4) {
                Ok(p) => p,
                Err(e) => {
                    t.failed(&e);
                    return Outcome::Failed(e);
                }
            };
            match hub.rt.block_on(pool.broadcast(&tx, &hint)) {
                Ok(txid) => {
                    t.done(format!("{txid}"));
                    Outcome::Broadcast(txid)
                }
                Err(e) => {
                    t.failed(&e);
                    Outcome::Failed(e)
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_panics_still_reports_so_the_prompt_can_close() {
        let (hub, inbox) = hub(&egui::Context::default(), None);
        hub.spawn(7, Cancel::default(), |_| panic!("a library gave up"));
        for _ in 0..50 {
            for e in inbox.drain() {
                if let Event::Done(7, Outcome::Failed(why)) = e {
                    assert!(why.contains("went wrong"));
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the panic left no Done event, so the prompt would never close");
    }
}
