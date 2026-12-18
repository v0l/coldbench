use crate::engine::Account;
use crate::logging;
use crate::net::Pool;
use crate::redact;
use crate::store;
use crate::work;
use bdk_wallet::KeychainKind;
use bdk_wallet::bitcoin::Network;
use hww::{Found, Kind, Notice, Prompt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const HELP: &str = "\
coldbench, a Bitcoin wallet for hardware signers

  coldbench                     open the window
  coldbench --devices           list plugged in devices and exit
  coldbench --dir DIR           keep wallets in DIR instead of the data folder

commands, each taking --dir DIR and --json
  status [NAME]                 what the wallets hold, and the last sync
  check                         the log, the settings, the wallets and the devices, in one go
  devices                       plugged in devices, kind, name and port
  fees [NAME]                   what the network asks for a transaction
  address NAME [--new]          the address to be paid at, and its path
  sync NAME [--limit N]         scan the wallet's addresses and save what came back
  sign FILE [--wallet NAME]     sign a .psbt on the device, writes FILE.signed.psbt
  config get [KEY]              one setting, or all of them
  config set KEY VALUE          change a setting, VALUE as JSON (true, 8, \"text\")
  config export [FILE]          the settings as JSON, on a line or to a file
  config import FILE            take settings from a file, keep the rest
  log path                      where the log is
  log tail [N]                  the last N lines of the log
  log export [FILE]             every log line there is, on a line or to a file
  log level [LEVEL]             what the log runs at, and set it with a level

  burst [BYTES]                 the biggest a log file gets, measured or measured again
  keep [FILES]                  how many log files stay, and set it with a number

Levels are error, warn, info, debug, trace. A wallet file that is encrypted is skipped, since
there is no window to type its password into.
";

fn tail(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => {
                it.next();
            }
            "--json" => {}
            other => out.push(other.to_string()),
        }
    }
    out
}

pub fn run(argv: &[String]) -> ExitCode {
    let mut args = argv.iter().skip(1);
    let mut dir: Option<PathBuf> = None;
    let mut json = false;
    let mut rest: Vec<String> = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--dir" => dir = args.next().map(PathBuf::from),
            "--json" => json = true,
            "-h" | "--help" | "help" => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("coldbench: unknown argument {other}");
                eprintln!("run `coldbench help` for what there is");
                return ExitCode::from(2);
            }
            _ => rest.push(a.clone()),
        }
    }
    let Some(dir) = dir.or_else(store::data_dir) else {
        eprintln!("coldbench: no data folder found, give --dir DIR");
        return ExitCode::from(2);
    };
    let settings = store::Store::open(&dir).settings().clone();
    let log = logging::init(&dir, settings.log_level.as_deref().and_then(logging::parse_level));
    let (cmd, words) =
        rest.split_first().map(|(c, t)| (c.as_str(), tail(t))).unwrap_or(("", Vec::new()));
    let r = match cmd {
        "" => {
            eprintln!("coldbench: say what to do, `coldbench help` lists the commands");
            return ExitCode::from(2);
        }
        "status" => status(&dir, &words, json),
        "check" => check(&dir, &words, json, log.as_deref()),
        "devices" => devices(json),
        "fees" => fees(&dir, &words, json),
        "address" => address(&dir, &words, json),
        "sync" => sync(&dir, &words, json),
        "sign" => sign(&dir, &words, json),
        "config" => config(&dir, &words, json),
        "log" => log_cmd(&dir, &words, json),
        "burst" => burst(&dir, &words, json),
        "keep" => keep(&dir, &words, json),
        other => {
            eprintln!("coldbench: unknown command {other}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => {
            drop(log);
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(job = cmd, why = %redact::text(&e), "the command failed");
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "error": e })).unwrap()
                );
            } else {
                eprintln!("{e}");
            }
            drop(log);
            ExitCode::FAILURE
        }
    }
}

fn code(c: ExitCode) -> i32 {
    match c {
        ExitCode::SUCCESS => 0,
        _ => 1,
    }
}

pub fn wants(argv: &[String]) -> Option<i32> {
    let mut args = argv.iter().skip(1);
    let mut first: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" | "-V" => {
                println!("coldbench {}", env!("CARGO_PKG_VERSION"));
                return Some(0);
            }
            "--devices" => first = Some("devices".to_string()),
            "-h" | "--help" | "help" => first = Some("help".to_string()),
            "--json" => {}
            "--dir" => {
                args.next();
            }
            other if other.starts_with('-') => {
                eprintln!("coldbench: unknown argument {other}");
                eprintln!("run `coldbench help` for what there is");
                return Some(2);
            }
            other => {
                first = Some(other.to_string());
                break;
            }
        }
    }
    let Some(cmd) = first else { return None };
    if !COMMANDS.contains(&cmd.as_str()) && cmd != "help" {
        eprintln!("coldbench: unknown command {cmd}");
        eprintln!("run `coldbench help` for what there is");
        return Some(2);
    }
    Some(code(run(argv)))
}

const COMMANDS: [&str; 11] = [
    "status", "check", "devices", "fees", "address", "sync", "sign", "config", "log", "burst",
    "keep",
];

fn parse_level(s: &str) -> Option<tracing_subscriber::filter::LevelFilter> {
    logging::parse_level(s)
}

fn wallets_dir(dir: &Path) -> PathBuf {
    dir.join("wallets")
}

fn names(accounts: &[Account]) -> String {
    if accounts.is_empty() {
        return "none".to_string();
    }
    accounts.iter().map(|a| a.meta.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn load(dir: &Path) -> Result<Vec<Account>, String> {
    let d = wallets_dir(dir);
    let Ok(entries) = std::fs::read_dir(&d) else { return Ok(Vec::new()) };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        if Account::is_locked(&p) {
            tracing::warn!(path = %p.display(), "a wallet file is encrypted, skipped");
            continue;
        }
        match Account::load(&p) {
            Ok(a) => out.push(a),
            Err(e) => {
                tracing::warn!(path = %p.display(), why = %redact::text(&e), "a wallet file could not be read")
            }
        }
    }
    out.sort_by_key(|a| a.meta.created);
    Ok(out)
}

fn pick<'a>(
    accounts: &'a [Account],
    name: Option<&str>,
    dir: &Path,
) -> Result<&'a Account, String> {
    match name {
        None => {
            accounts.first().ok_or_else(|| format!("no wallet in {}", wallets_dir(dir).display()))
        }
        Some(n) => accounts
            .iter()
            .find(|a| {
                a.meta.name.eq_ignore_ascii_case(n)
                    || a.file().file_name().is_some_and(|f| f.to_string_lossy().contains(n))
            })
            .ok_or_else(|| format!("no wallet called {n}, these are: {}", names(accounts))),
    }
}

fn arg(args: &[String], i: usize) -> Option<&str> {
    args.get(i).filter(|a| !a.starts_with('-')).map(String::as_str)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn status(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let accounts = load(dir)?;
    let name = arg(args, 0);
    let mut rows = Vec::new();
    for a in accounts
        .iter()
        .filter(|a| name.is_none() || a.meta.name.eq_ignore_ascii_case(name.unwrap()))
    {
        let b = a.balance();
        let key = a
            .meta
            .xpub
            .parse::<bdk_wallet::bitcoin::bip32::Xpub>()
            .map_err(|e| format!("{}: {e}", a.file().display()))
            .map(|x| redact::xpub(&x))?;
        rows.push(serde_json::json!({
            "name": a.meta.name,
            "file": a.file().display().to_string(),
            "network": crate::engine::network_name(a.meta.network),
            "script": format!("{:?}", a.meta.script),
            "device": a.meta.kind.label(),
            "account": a.meta.account,
            "fingerprint": a.meta.fingerprint,
            "key": key,
            "tip": a.tip(),
            "confirmed": b.confirmed,
            "pending": b.pending,
            "incoming": b.incoming,
            "immature": b.immature,
            "transactions": a.txs().len(),
            "utxos": a.utxos().len(),
            "addresses": a.addresses(KeychainKind::External).len(),
            "encrypted": a.encrypted(),
            "last_sync": a.meta.last_sync,
            "labels": a.meta.labels.len(),
            "own_servers": !a.meta.spread(),
            "parallel": a.meta.parallel,
        }));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "wallets": rows, "count": rows.len() })
            )
            .unwrap()
        );
        return Ok(());
    }
    if rows.is_empty() {
        println!("no wallets in {}", wallets_dir(dir).display());
        return Ok(());
    }
    for w in &rows {
        let n = |k: &str| w[k].as_u64().unwrap_or(0);
        let s = |k: &str| w[k].as_str().unwrap_or("?");
        println!(
            "{}  {}  {} sats confirmed, {} pending  {} transactions, {} coins, tip {}",
            s("name"),
            s("network"),
            n("confirmed"),
            n("pending"),
            n("transactions"),
            n("utxos"),
            n("tip"),
        );
        println!(
            "  {}  {} account {}  key {}  file {}",
            s("device"),
            s("script"),
            n("account"),
            s("key"),
            s("file"),
        );
        match w["last_sync"].as_u64() {
            Some(t) => println!("  last synced {}", crate::units::ago(t, crate::units::now())),
            None => println!("  never synced"),
        }
    }
    Ok(())
}

fn check(dir: &Path, args: &[String], json: bool, log: Option<&Path>) -> Result<(), String> {
    let deep = flag(args, "--devices");
    let store = store::Store::open(dir);
    let files = logging::log_files(dir);
    let tail: Vec<String> = match files.last() {
        Some(f) => std::fs::read_to_string(f)
            .map(|t| {
                t.lines()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let accounts = load(dir)?;
    let locked: Vec<String> = std::fs::read_dir(wallets_dir(dir))
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "json") && Account::is_locked(p))
                .map(|p| p.display().to_string())
                .collect()
        })
        .unwrap_or_default();
    let devices = if deep {
        let t = std::time::Instant::now();
        let found = hww::enumerate();
        Some((found, t.elapsed().as_millis()))
    } else {
        None
    };
    let out = serde_json::json!({
        "dir": dir.display().to_string(),
        "log": {
            "file": log.map(|p| p.display().to_string()),
            "files": files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>(),
            "level": logging::level().to_string(),
            "store_level": store.settings().log_level,
            "env": std::env::var("COLD_BENCH_LOG").ok(),
            "last": tail,
        },
        "settings": store.export(),
        "store": store.path().display().to_string(),
        "seeded_from": store.seeded().then(|| store.path().with_file_name(store::SEED).display().to_string()),
        "wallets": accounts.len(),
        "locked": locked,
        "balances": accounts.iter().map(|a| serde_json::json!({
            "name": a.meta.name,
            "confirmed": a.balance().confirmed,
            "pending": a.balance().pending,
            "transactions": a.txs().len(),
            "last_sync": a.meta.last_sync,
        })).collect::<Vec<_>>(),
        "devices": devices.as_ref().map(|(f, ms)| serde_json::json!({ "found": f.len(), "took_ms": ms })),
    });
    if json {
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        println!("folder {}", out["dir"]);
        println!(
            "log {} at {}",
            out["log"]["file"].as_str().unwrap_or("nowhere yet"),
            out["log"]["level"]
        );
        for l in tail {
            println!("  {l}");
        }
        println!("settings in {}", out["store"]);
        for k in store::keys() {
            println!("  {k} = {}", out["settings"][&k]);
        }
        println!("{} wallet(s), {} of them encrypted", accounts.len(), locked.len());
        for b in out["balances"].as_array().unwrap() {
            println!(
                "  {}  {} sats confirmed, {} pending",
                b["name"], b["confirmed"], b["pending"]
            );
        }
        match &devices {
            Some((f, ms)) => println!("{} device(s) in {ms} ms", f.len()),
            None => println!("devices not asked, give --devices to ask"),
        }
    }
    let wrong = !locked.is_empty() || accounts.is_empty();
    if wrong {
        return Err("something to look at: an encrypted wallet, or no wallet at all".to_string());
    }
    Ok(())
}

fn devices(json: bool) -> Result<(), String> {
    let t = std::time::Instant::now();
    let found = hww::enumerate();
    if json {
        let rows: Vec<serde_json::Value> = found
            .iter()
            .map(|f| serde_json::json!({ "kind": f.kind.label(), "name": f.name, "id": f.id }))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({ "devices": rows, "count": rows.len(), "took_ms": t.elapsed().as_millis() })).unwrap()
        );
        return Ok(());
    }
    println!("{} device(s) found in {} ms", found.len(), t.elapsed().as_millis());
    for f in &found {
        println!("  {}  {}  {}", f.kind.label(), f.name, f.id);
    }
    if found.is_empty() {
        println!(
            "nothing plugged in, or no permission: on Linux install packaging/linux/60-coldbench.rules"
        );
    }
    Ok(())
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    crate::work::use_ring();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

fn fees(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let accounts = load(dir)?;
    let a = pick(&accounts, arg(args, 0), dir)?;
    let network = a.meta.network;
    let servers = a.meta.servers();
    let count = servers.len();
    let t = logging::Took::new("fees");
    let rt = runtime()?;
    let pool = rt.block_on(Pool::connect(
        servers,
        network,
        b"fees",
        4,
        work::load_pins(Some(&dir.join("pins.json"))),
    ))?;
    match rt.block_on(pool.fees()) {
        Ok(f) => {
            t.done(format!("{} sat/vB for the next block", f.fast));
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "network": crate::engine::network_name(network), "servers": count,
                        "fast": f.fast, "medium": f.medium, "slow": f.slow, "minimum": f.minimum,
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "next block {} sat/vB, within 3 {}, within 6 {}, minimum {}",
                    f.fast, f.medium, f.slow, f.minimum
                );
            }
            Ok(())
        }
        Err(e) => {
            t.failed(&e);
            Err(e)
        }
    }
}

fn address(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let mut accounts = load(dir)?;
    let name = arg(args, 0).ok_or("which wallet? `coldbench status` lists them")?;
    let fresh = flag(args, "--new");
    let found = accounts.iter().position(|a| a.meta.name.eq_ignore_ascii_case(name));
    let Some(i) = found else {
        return Err(format!("no wallet called {name}, these are: {}", names(&accounts)));
    };
    let a = &mut accounts[i];
    let t = logging::Took::new("address");
    let row = if fresh { a.another() } else { a.receive() };
    let saved = a.save();
    t.done(format!("{} at {}", a.meta.name, row.path));
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "name": a.meta.name,
                "network": crate::engine::network_name(a.meta.network),
                "index": row.index,
                "path": row.path,
                "address": row.address,
                "balance": row.balance,
            }))
            .unwrap()
        );
    } else {
        println!("{}  {}\n  {}", a.meta.name, row.address, row.path);
    }
    saved
}

fn sync(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let mut accounts = load(dir)?;
    let name = arg(args, 0).ok_or("which wallet? `coldbench status` lists them")?;
    let found = accounts.iter().position(|a| {
        a.meta.name.eq_ignore_ascii_case(name)
            || a.file().file_name().is_some_and(|f| f.to_string_lossy().contains(name))
    });
    let Some(i) = found else {
        return Err(format!("no wallet called {name}, these are: {}", names(&accounts)));
    };
    let a = &mut accounts[i];
    let network = a.meta.network;
    let servers = a.meta.servers();
    let count = servers.len();
    let salt = a.meta.salt.as_bytes().to_vec();
    let limit: usize = args
        .windows(2)
        .find(|w| w[0] == "--limit")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(a.meta.parallel);
    let parallel = limit.clamp(1, a.meta.parallel.max(1));
    let (known, anchored, floor) = a.known();
    let request = a.scan_request();
    let t = logging::Took::new("sync");
    let rt = runtime()?;
    let pool = rt.block_on(Pool::connect(
        servers,
        network,
        &salt,
        parallel,
        work::load_pins(Some(&dir.join("pins.json"))),
    ))?;
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = seen.clone();
    let r = rt.block_on(pool.scan(request, crate::engine::GAP, known, anchored, floor, |n| {
        counter.store(n, std::sync::atomic::Ordering::Relaxed);
    }));
    let checked = seen.load(std::sync::atomic::Ordering::Relaxed);
    let report = pool.report.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let update = match r {
        Ok(u) => u,
        Err(e) => {
            t.failed(&e);
            return Err(e);
        }
    };
    if let Err(e) = a.apply_scan(update) {
        t.failed(&e);
        return Err(e);
    }
    t.done(format!(
        "{} addresses, {} with a proof, {} operators",
        report.addresses,
        report.verified,
        report.spread.len()
    ));
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "name": a.meta.name,
                "addresses": report.addresses,
                "verified": report.verified,
                "operators": report.spread,
                "skipped": report.skipped,
                "servers": count,
                "addresses_checked": checked,
                "balance": { "confirmed": a.balance().confirmed, "pending": a.balance().pending },
                "transactions": a.txs().len(),
                "tip": a.tip(),
                "file": a.file().display().to_string(),
            }))
            .unwrap()
        );
    } else {
        println!(
            "{} addresses checked, {} confirmed with a proof",
            report.addresses, report.verified
        );
        for (op, n) in &report.spread {
            println!("  {op}: {n}");
        }
        for s in &report.skipped {
            println!("  skipped {s}");
        }
        println!("saved to {}", a.file().display());
    }
    Ok(())
}

fn sign(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let file = arg(args, 0).ok_or("which .psbt file?")?;
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    let psbt = crate::app::parse_psbt(&bytes)?;
    let wallet: Option<hww::Kind> = args.windows(2).find(|w| w[0] == "--wallet").and_then(|w| {
        load(dir).ok().and_then(|a| {
            a.into_iter().find(|a| a.meta.name.eq_ignore_ascii_case(&w[1])).map(|a| a.meta.kind)
        })
    });
    let network = wallet.map(|_| Network::Bitcoin).unwrap_or(Network::Bitcoin);
    let kind = wallet.unwrap_or(Kind::Jade);
    let found: Vec<Found> = hww::enumerate_fresh().into_iter().filter(|f| f.kind == kind).collect();
    let Some(f) = found.first().cloned() else {
        let e = format!("no {} plugged in", kind.label());
        tracing::warn!(why = %e);
        return Err(e);
    };
    let t = logging::Took::new("sign");
    let out = file.replace(".psbt", ".signed.psbt");
    let say = Say;
    let mut dev = match hww::open(&f, network, &say) {
        Ok(d) => d,
        Err(e) => {
            t.failed(&e.to_string());
            return Err(e.to_string());
        }
    };
    let signed = match dev.sign_psbt(psbt, &say) {
        Ok(s) => s,
        Err(e) => {
            t.failed(&e.to_string());
            return Err(e.to_string());
        }
    };
    std::fs::write(&out, signed.serialize()).map_err(|e| format!("{out}: {e}"))?;
    let info = dev.info();
    let who = redact::device(
        info.kind.label(),
        &info.model,
        &info.firmware,
        &info.fingerprint.to_string(),
        info.label.as_deref(),
    );
    let what = redact::psbt(&signed);
    t.done(format!("{who}, {what}, written to {out}"));
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "file": out, "device": who, "signed": what })
            )
            .unwrap()
        );
    } else {
        println!("{who} signed it, written to {out}");
    }
    Ok(())
}

fn config(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let mut s = store::Store::open(dir);
    let what: Vec<&str> =
        args.iter().take(3).filter(|a| !a.starts_with('-')).map(String::as_str).collect();
    match what.first().copied().unwrap_or("get") {
        "get" => match what.get(1) {
            None => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&s.export()).unwrap());
                } else {
                    for k in store::keys() {
                        println!("{k} = {}", s.get(&k).unwrap_or(serde_json::Value::Null));
                    }
                    println!("in {}", s.path().display());
                }
                Ok(())
            }
            Some(k) => {
                let v = s.get(k)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap());
                } else {
                    println!("{v}");
                }
                Ok(())
            }
        },
        "set" => {
            let (k, v) = (
                what.get(1).copied().ok_or("which setting?")?,
                what.get(2).copied().ok_or("a value, as JSON")?,
            );
            let value = if v.starts_with('"') || v.parse::<serde_json::Value>().is_ok() {
                v.to_string()
            } else {
                format!("\"{v}\"")
            };
            s.set(k, &value)?;
            println!("{k} = {}", s.get(k)?);
            Ok(())
        }
        "export" => {
            let text = serde_json::to_string_pretty(&s.export()).unwrap();
            match what.get(1) {
                Some(f) if !f.starts_with('-') => {
                    std::fs::write(f, format!("{text}\n")).map_err(|e| format!("{f}: {e}"))?;
                    println!("{f}");
                }
                _ => print!("{text}"),
            }
            Ok(())
        }
        "import" => {
            let f = what.get(1).copied().ok_or("a file to read the settings from")?;
            let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
            let n = s.import(&text)?;
            println!("imported {n} settings from {f}");
            Ok(())
        }
        other => Err(format!("unknown config command {other}, one of: get, set, export, import")),
    }
}

fn log_cmd(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let what: Vec<&str> =
        args.iter().take(2).filter(|a| !a.starts_with('-')).map(String::as_str).collect();
    match what.first().copied().unwrap_or("path") {
        "path" => {
            let p = logging::log_file(dir);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "dir": logging::log_dir(dir).display().to_string(),
                        "file": p.display().to_string(),
                        "exists": p.exists(),
                        "level": logging::level().to_string(),
                        "files": logging::log_files(dir).iter().map(|f| f.display().to_string()).collect::<Vec<_>>(),
                    }))
                    .unwrap()
                );
            } else if p.exists() {
                println!("{}", p.display());
            } else {
                println!("no log yet in {}", logging::log_dir(dir).display());
            }
            Ok(())
        }
        "tail" => {
            let n: usize = what.get(1).and_then(|s| s.parse().ok()).unwrap_or(40);
            let files = logging::log_files(dir);
            let Some(last) = files.last() else {
                return Err(format!("no log yet in {}", logging::log_dir(dir).display()));
            };
            let text =
                std::fs::read_to_string(last).map_err(|e| format!("{}: {e}", last.display()))?;
            let lines: Vec<&str> = text.lines().collect();
            let from = lines.len().saturating_sub(n);
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "file": last.display().to_string(), "lines": &lines[from..] })).unwrap());
            } else {
                for l in &lines[from..] {
                    println!("{l}");
                }
            }
            Ok(())
        }
        "export" => {
            let files = logging::log_files(dir);
            if files.is_empty() {
                return Err(format!("no log yet in {}", logging::log_dir(dir).display()));
            }
            let mut text = String::new();
            for f in &files {
                text.push_str(
                    &std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?,
                );
            }
            match what.get(1) {
                Some(out) if !out.starts_with('-') => {
                    std::fs::write(out, &text).map_err(|e| format!("{out}: {e}"))?;
                    println!("{out}  {} lines", text.lines().count());
                }
                _ => print!("{text}"),
            }
            Ok(())
        }
        "level" => match what.get(1) {
            None => {
                let from_store = store::Store::open(dir).settings().log_level.clone();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "running": logging::level().to_string(),
                            "store": from_store,
                            "env": std::env::var("COLD_BENCH_LOG").ok(),
                        }))
                        .unwrap()
                    );
                } else {
                    println!("running at {}", logging::level());
                    println!(
                        "store says {}",
                        from_store.as_deref().unwrap_or("(nothing, so info)")
                    );
                    println!(
                        "env says {}",
                        std::env::var("COLD_BENCH_LOG").unwrap_or_else(|_| "(nothing)".into())
                    );
                }
                Ok(())
            }
            Some(l) => {
                let level = parse_level(l).ok_or_else(|| {
                    format!("{l} is not a level, one of: error, warn, info, debug, trace")
                })?;
                logging::set_level(level);
                store::Store::open(dir).set("log_level", &format!("\"{l}\""))?;
                println!("the log runs at {l} from now on, and the next run starts at it");
                Ok(())
            }
        },
        other => Err(format!("unknown log command {other}, one of: path, tail, export, level")),
    }
}

fn burst(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let files = logging::log_files(dir);
    match arg(args, 0) {
        None => {
            let measured = logging::measured(dir);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "roll_at": logging::roll_at_bytes(dir),
                        "measured": measured,
                        "files": logging::measure(dir),
                        "biggest": files.iter().map(|f| std::fs::metadata(f).map(|m| m.len()).unwrap_or(0)).max().unwrap_or(0),
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "{} rolls at {}",
                    logging::log_file(dir).display(),
                    logging::roll_at_bytes(dir)
                );
                match measured {
                    Some(n) => {
                        println!("measured burst {n}, biggest file now {}", logging::measure(dir))
                    }
                    None => println!(
                        "nothing measured yet, run `coldbench burst BYTES` with the biggest a burst ever got"
                    ),
                }
            }
            Ok(())
        }
        Some(n) => {
            let bytes: u64 = n.parse().map_err(|_| format!("{n} is not a number of bytes"))?;
            logging::remember(dir, bytes).map_err(|e| e.to_string())?;
            println!(
                "the burst is remembered as {bytes}, rolls at {}",
                logging::roll_at_bytes(dir)
            );
            println!("biggest file now {}", logging::measure(dir));
            Ok(())
        }
    }
}

fn keep(dir: &Path, args: &[String], json: bool) -> Result<(), String> {
    let mut s = store::Store::open(dir);
    match arg(args, 0) {
        None => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "keep": s.settings().log_keep,
                        "files": logging::log_files(dir).len(),
                    }))
                    .unwrap()
                );
            } else {
                println!(
                    "{} file(s) kept, {} now in {}",
                    s.settings().log_keep,
                    logging::log_files(dir).len(),
                    logging::log_dir(dir).display()
                );
            }
            Ok(())
        }
        Some(n) => {
            let files: u32 = n.parse().map_err(|_| format!("{n} is not a number of files"))?;
            s.set("log_keep", n)?;
            println!("{files} file(s) kept from now on");
            Ok(())
        }
    }
}

struct Say;

impl Prompt for Say {
    fn notify(&self, n: Notice) {
        eprintln!("{}", redact::text(&format!("{n:?}")));
    }
    fn pin_matrix(&self) -> Option<String> {
        None
    }
    fn passphrase(&self) -> Option<hww::Passphrase> {
        None
    }
    fn cancelled(&self) -> bool {
        false
    }
}
