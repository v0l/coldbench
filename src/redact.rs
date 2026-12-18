use bdk_wallet::bitcoin::bip32::Xpub;
use std::borrow::Cow;

pub fn xpub(x: &Xpub) -> String {
    format!("xpub#{}", x.fingerprint())
}

pub fn psbt(p: &bdk_wallet::bitcoin::Psbt) -> String {
    let signed = p
        .inputs
        .iter()
        .filter(|i| {
            !i.partial_sigs.is_empty()
                || i.final_script_witness.is_some()
                || i.final_script_sig.is_some()
        })
        .count();
    format!(
        "psbt {} with {} in, {} out, {} sats to the outputs, {signed} of {} inputs signed",
        &p.unsigned_tx.compute_txid().to_string()[..8],
        p.unsigned_tx.input.len(),
        p.unsigned_tx.output.len(),
        p.unsigned_tx.output.iter().map(|o| o.value.to_sat()).sum::<u64>(),
        p.inputs.len()
    )
}

pub fn device(
    kind: &str,
    model: &str,
    firmware: &str,
    fingerprint: &str,
    label: Option<&str>,
) -> String {
    match label {
        Some(l) => format!(
            "{kind} {model} firmware {firmware} fingerprint {fingerprint} label {}",
            text(l)
        ),
        None => format!("{kind} {model} firmware {firmware} fingerprint {fingerprint}"),
    }
}

const WORD: usize = 8;

pub fn text(s: &str) -> Cow<'_, str> {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let n = word.chars().count();
        if n >= WORD {
            out.push_str(&format!("[{n} chars]"));
        } else {
            out.push_str(word);
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bdk_wallet::bitcoin::bip32::{Xpriv, Xpub};
    use bdk_wallet::bitcoin::secp256k1::Secp256k1;
    use bdk_wallet::bitcoin::{Amount, Network, OutPoint, Psbt, Transaction, TxOut};
    use std::str::FromStr;

    fn noise(n: usize) -> String {
        let mut out = String::new();
        while out.len() < n {
            out.push_str(&format!("{:02x}{:02x}{:02x}{:02x}", n as u8, out.len() as u8, 7u8, 29u8));
        }
        out.chars().take(n).collect()
    }

    fn seed_from(what: &[u8]) -> [u8; 32] {
        use bdk_wallet::bitcoin::hashes::{Hash, sha256d};
        let mut seed = [0u8; 32];
        seed.copy_from_slice(&sha256d::Hash::hash(what).to_byte_array());
        seed
    }

    fn tx(seed: &[u8; 32]) -> Transaction {
        let mut script = vec![0u8; 22];
        let n = seed.len().min(22);
        script[..n].copy_from_slice(&seed[..n]);
        Transaction {
            version: bdk_wallet::bitcoin::transaction::Version::TWO,
            lock_time: bdk_wallet::bitcoin::absolute::LockTime::ZERO,
            input: vec![bdk_wallet::bitcoin::TxIn {
                previous_output: OutPoint {
                    txid: bdk_wallet::bitcoin::Txid::from_raw_hash(
                        bdk_wallet::bitcoin::hashes::Hash::hash(seed),
                    ),
                    vout: (seed[0] % 4) as u32,
                },
                script_sig: bdk_wallet::bitcoin::ScriptBuf::new(),
                sequence: bdk_wallet::bitcoin::Sequence::MAX,
                witness: bdk_wallet::bitcoin::Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(
                    u64::from_be_bytes(seed[..8].try_into().unwrap()) % 1_000_000 + 1000,
                ),
                script_pubkey: bdk_wallet::bitcoin::ScriptBuf::from_bytes(script),
            }],
        }
    }

    fn signed_input(secret: &[u8; 32]) -> bdk_wallet::bitcoin::ecdsa::Signature {
        use bdk_wallet::bitcoin::hashes::{Hash, sha256d};
        use bdk_wallet::bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
        let secp = Secp256k1::new();
        let key = SecretKey::from_slice(secret).unwrap();
        let msg = Message::from_digest(sha256d::Hash::hash(secret).to_byte_array());
        let mut der = secp.sign_ecdsa(&msg, &key).serialize_der().to_vec();
        der.push(1);
        bdk_wallet::bitcoin::ecdsa::Signature::from_slice(&der)
            .expect("a signature of the right shape")
    }

    fn secrets(seed: &[u8; 32]) -> Vec<String> {
        let secp = Secp256k1::new();
        let secret = bdk_wallet::bitcoin::secp256k1::SecretKey::from_slice(seed).unwrap();
        let m = Xpriv::new_master(Network::Bitcoin, seed).unwrap();
        let path = hww::account_path(hww::Script::Native, Network::Bitcoin, 0);
        let xpub = Xpub::from_priv(&secp, &m.derive_priv(&secp, &path).unwrap());
        let psbt = Psbt::from_unsigned_tx(tx(seed)).unwrap();
        let mut signed = psbt.clone();
        let id = bdk_wallet::bitcoin::PublicKey::new(
            bdk_wallet::bitcoin::secp256k1::Keypair::from_secret_key(&secp, &secret).public_key(),
        );
        signed.inputs[0].partial_sigs.insert(id, signed_input(seed));
        let mut words = String::new();
        for i in 0..24 {
            let n = 8 + (seed[i % 32] % 4) as usize;
            words.push_str(&noise(n));
            words.push(' ');
        }
        let mut phrase = String::new();
        for _ in 0..8 {
            phrase.push_str(&noise(12));
            phrase.push(' ');
        }
        let address = bdk_wallet::bitcoin::Address::p2wpkh(
            &bdk_wallet::bitcoin::CompressedPublicKey(
                bdk_wallet::bitcoin::secp256k1::Keypair::from_secret_key(&secp, &secret)
                    .public_key(),
            ),
            Network::Bitcoin,
        )
        .to_string();
        let descriptor = format!("wpkh([{}/{}]{}/*)#aabbccdd", m.fingerprint(&secp), path, xpub);
        let reply = noise(400);
        vec![
            words.trim().to_string(),
            phrase.trim().to_string(),
            xpub.to_string(),
            format!("zpub{}", &xpub.to_string()[4..]),
            m.derive_priv(&secp, &path).unwrap().to_string(),
            psbt.serialize().iter().map(|b| format!("{b:02x}")).collect::<String>(),
            format!("{:?}", signed),
            format!("{:?}", signed.inputs[0].bip32_derivation),
            format!(
                "{:?}",
                signed.inputs[0]
                    .non_witness_utxo
                    .as_ref()
                    .map(|o| o.output.last().map(|o| o.script_pubkey.clone()))
            ),
            address.clone(),
            format!("{address} with 1250000 sats on it"),
            descriptor,
            reply.clone(),
            reply,
        ]
    }

    fn every_route(seed: &[u8; 32]) {
        for secret in secrets(seed) {
            let pieces: Vec<String> = secret
                .as_bytes()
                .windows(8)
                .map(|w| String::from_utf8_lossy(w).to_string())
                .filter(|w| w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                .collect();
            let parsed = secret.parse::<Xpub>().ok();
            let psbts = Psbt::from_str(&secret).ok();
            let routes: Vec<(&str, String)> = vec![
                ("text", text(&secret).to_string()),
                (
                    "text in a sentence",
                    text(&format!("the key was {secret}, and it is long")).to_string(),
                ),
                ("xpub", parsed.as_ref().map(xpub).unwrap_or_default()),
                ("psbt", psbts.as_ref().map(psbt).unwrap_or_default()),
                ("device", device("Jade", "Jade Plus", "1.2.3", "deadbeef", Some(&secret))),
            ];
            for (where_from, line) in routes {
                for piece in &pieces {
                    assert!(
                        !line.contains(piece.as_str()),
                        "a piece of a secret survived {where_from}: {line}"
                    );
                }
            }
        }
    }

    #[test]
    fn no_secret_survives_any_log_line() {
        for i in 0..32u32 {
            let seed = seed_from(&i.to_be_bytes());
            every_route(&seed);
        }
    }

    #[test]
    fn no_secret_survives_a_log_line_at_any_level() {
        use tracing_subscriber::filter::LevelFilter;
        let seed = seed_from(b"canary at every level");
        let secrets = secrets(&seed);
        let pieces: Vec<String> = secrets
            .iter()
            .flat_map(|s| {
                s.as_bytes()
                    .windows(8)
                    .map(|w| String::from_utf8_lossy(w).to_string())
                    .filter(|w| w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                    .collect::<Vec<String>>()
            })
            .collect();
        for level in [
            LevelFilter::ERROR,
            LevelFilter::WARN,
            LevelFilter::INFO,
            LevelFilter::DEBUG,
            LevelFilter::TRACE,
        ] {
            let mut lines: Vec<String> = Vec::new();
            for secret in &secrets {
                lines.push(crate::logging::capture(
                    level,
                    &[crate::redact::text(secret).to_string()],
                ));
                lines.push(crate::logging::capture(
                    level,
                    &[crate::redact::device(
                        "Jade",
                        "Jade Plus",
                        "1.2.3",
                        "deadbeef",
                        Some(secret),
                    )
                    .to_string()],
                ));
            }
            let all = lines.join("\n");
            if level != LevelFilter::ERROR && level != LevelFilter::WARN {
                assert!(!all.is_empty(), "nothing was captured at {level}");
            }
            for piece in &pieces {
                if piece.len() >= 8 {
                    assert!(
                        !all.contains(piece.as_str()),
                        "a piece of a secret survived the log at {level}: {piece}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_xpub_is_cut_to_its_fingerprint() {
        let secp = Secp256k1::new();
        let m = Xpriv::new_master(Network::Bitcoin, &[7u8; 64]).unwrap();
        let path = hww::account_path(hww::Script::Native, Network::Bitcoin, 0);
        let x = Xpub::from_priv(&secp, &m.derive_priv(&secp, &path).unwrap());
        let line = xpub(&x);
        assert!(line.starts_with("xpub#"));
        assert!(!line.contains(&x.to_string()));
        assert!(!line.contains(&x.to_string()[..20]));
    }

    #[test]
    fn a_transaction_goes_out_as_counts_and_a_txid() {
        let seed = seed_from(b"counts and a txid");
        let p = Psbt::from_unsigned_tx(tx(&seed)).unwrap();
        let line = psbt(&p);
        assert!(line.contains("1 in, 1 out"));
        assert!(line.contains("0 of 1 inputs signed"));
        assert!(
            !line.contains(&p.unsigned_tx.compute_txid().to_string()),
            "the txid is whole in {line}"
        );
    }

    #[test]
    fn ordinary_words_survive_and_long_ones_do_not() {
        assert_eq!(text("mainnet"), "mainnet");
        assert_eq!(text("the wallet is on a Jade"), "the wallet is on a Jade");
        assert_eq!(text("sent 123 sats to someone"), "sent 123 sats to someone");
        assert_eq!(text(&"a".repeat(8)), "[8 chars]");
        assert_eq!(text(&"a".repeat(7)).as_ref(), "a".repeat(7).as_str());
    }
}
