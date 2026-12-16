//! What may go into a log line.
//!
//! A wallet log is read by whoever debugs a problem, and it lives on disk after the window is
//! closed. So the things a person would never want written down are cut here, once, and every
//! place that logs a key, a transaction or a device reply goes through this module.
//!
//! The rules:
//!
//! * an extended public key never goes out whole, only its fingerprint, so a log cannot be paired
//!   with the wallet's coins;
//! * a transaction goes out as counts and a txid, never an address, and never any script, witness
//!   or signature;
//! * a device reply goes out as its kind and its length, never its bytes, since a reply can carry
//!   a key or a seed.
//!
//! Amounts in sats are fine on their own: they are public once spent, and nothing here pairs them
//! with an address. Addresses are not fine, because an address names a coin.

use bdk_wallet::bitcoin::bip32::Xpub;
use std::borrow::Cow;

/// An extended public key, cut to what is safe to write down.
pub fn xpub(x: &Xpub) -> String {
    format!("xpub#{}", x.fingerprint())
}

/// A transaction, cut to counts and the first few characters of its txid.
pub fn psbt(p: &bdk_wallet::bitcoin::Psbt) -> String {
    let signed = p
        .inputs
        .iter()
        .filter(|i| !i.partial_sigs.is_empty() || i.final_script_witness.is_some() || i.final_script_sig.is_some())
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

/// What a device said about itself, in words only. The label is a name a person chose on the
/// device, so a long one is replaced like any other secret shaped word.
pub fn device(kind: &str, model: &str, firmware: &str, fingerprint: &str, label: Option<&str>) -> String {
    match label {
        Some(l) => format!("{kind} {model} firmware {firmware} fingerprint {fingerprint} label {}", text(l)),
        None => format!("{kind} {model} firmware {firmware} fingerprint {fingerprint}"),
    }
}

/// The shortest a word of a BIP39 seed can be. A word this long or longer is replaced, since a
/// seed, a key, an address and a device reply are all made of words at least this long.
const WORD: usize = 8;

/// A line of text that might carry a key, an address, a passphrase or a reply, made safe.
///
/// Every word of 8 characters or more is the shape of something the app must never write down: one
/// word of a BIP39 seed, an xpub, a bech32 address, a base64 witness, a serial or a hex device
/// reply. Each is replaced by its length. A word of up to 7 is left as it is, so a sentence, a
/// wallet name, a network and a device kind still read.
///
/// An address beside an amount names a coin, so no address is logged at all: the code that logs an
/// address gives the path or the balance instead.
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
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng, RngCore};
    use std::str::FromStr;

    /// A run of secret shaped text, from a random seed each run.
    fn noise(rng: &mut StdRng, n: usize) -> String {
        (0..n).map(|_| char::from(rng.gen_range(b'a'..=b'z'))).collect()
    }

    fn tx(rng: &mut StdRng) -> Transaction {
        let mut script = vec![0u8; 22];
        rng.fill_bytes(&mut script);
        Transaction {
            version: bdk_wallet::bitcoin::transaction::Version::TWO,
            lock_time: bdk_wallet::bitcoin::absolute::LockTime::ZERO,
            input: vec![bdk_wallet::bitcoin::TxIn {
                previous_output: OutPoint { txid: bdk_wallet::bitcoin::Txid::from_raw_hash(bdk_wallet::bitcoin::hashes::Hash::hash(&rng.r#gen::<[u8; 32]>())), vout: rng.gen_range(0..4) },
                script_sig: bdk_wallet::bitcoin::ScriptBuf::new(),
                sequence: bdk_wallet::bitcoin::Sequence::MAX,
                witness: bdk_wallet::bitcoin::Witness::new(),
            }],
            output: vec![TxOut {
                value: Amount::from_sat(rng.gen_range(1000..1_000_000)),
                script_pubkey: bdk_wallet::bitcoin::ScriptBuf::from_bytes(script),
            }],
        }
    }

    /// A real signature of the seed bytes, in the shape a PSBT carries: DER with a sighash byte.
    fn signed_input_signature(secret: &[u8; 32]) -> bdk_wallet::bitcoin::ecdsa::Signature {
        use bdk_wallet::bitcoin::hashes::{Hash, sha256d};
        use bdk_wallet::bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
        let secp = Secp256k1::new();
        let key = SecretKey::from_slice(secret).unwrap();
        let msg = Message::from_digest(sha256d::Hash::hash(secret).to_byte_array());
        let s = secp.sign_ecdsa(&msg, &key);
        let mut der = s.serialize_der().to_vec();
        der.push(1);
        bdk_wallet::bitcoin::ecdsa::Signature::from_slice(&der).expect("a signature of the right shape")
    }

    /// Every kind of secret the app can hold, generated here rather than written down, so a copy of
    /// this file cannot leak one and so the set grows with the code.
    fn secrets(rng: &mut StdRng) -> Vec<String> {
        let secp = Secp256k1::new();
        let mut seed = [0u8; 32];
        rng.fill_bytes(&mut seed);
        let m = Xpriv::new_master(Network::Bitcoin, &seed).unwrap();
        let path = hww::account_path(hww::Script::Native, Network::Bitcoin, 0);
        let xpub = Xpub::from_priv(&secp, &m.derive_priv(&secp, &path).unwrap());
        let psbt = Psbt::from_unsigned_tx(tx(rng)).unwrap();
        let mut signed = psbt.clone();
        let secret_bytes = bdk_wallet::bitcoin::secp256k1::SecretKey::from_slice(&seed).unwrap();
        let id = bdk_wallet::bitcoin::PublicKey::new(
            bdk_wallet::bitcoin::secp256k1::Keypair::from_secret_key(&secp, &secret_bytes).public_key(),
        );
        signed.inputs[0].partial_sigs.insert(id, signed_input_signature(&seed));
        let mut words = String::new();
        for _ in 0..24 {
            let n = rng.gen_range(8..12);
            words.push_str(&noise(rng, n));
            words.push(' ');
        }
        let mut phrase = String::new();
        for _ in 0..8 {
            phrase.push_str(&noise(rng, 12));
            phrase.push(' ');
        }
        let xprv = m.derive_priv(&secp, &path).unwrap();
        let address = bdk_wallet::bitcoin::Address::p2wpkh(
            &bdk_wallet::bitcoin::CompressedPublicKey(
                bdk_wallet::bitcoin::secp256k1::Keypair::from_secret_key(&secp, &secret_bytes).public_key(),
            ),
            Network::Bitcoin,
        )
        .to_string();
        let descriptor = format!("wpkh([{}/{}]{}/*)#{}", m.fingerprint(&secp), path, xpub, "aabbccdd");
        let reply = noise(rng, 400);
        vec![
            words.trim().to_string(),
            phrase.trim().to_string(),
            xpub.to_string(),
            format!("zpub{}", &xpub.to_string()[4..]),
            xprv.to_string(),
            psbt.serialize().iter().map(|b| format!("{b:02x}")).collect::<String>(),
            format!("{:?}", signed),
            format!("{:?}", signed.inputs[0].bip32_derivation),
            format!("{:?}", signed.inputs[0].non_witness_utxo.as_ref().map(|o| o.output.last().map(|o| o.script_pubkey.clone()))),
            address.clone(),
            format!("{address} with 1250000 sats on it"),
            descriptor,
            reply.clone(),
            reply,
        ]
    }

    /// A secret must not survive in any form the log could print: whole, or in a piece of eight
    /// characters that is a whole word of it, since a truncated secret is still a secret.
    fn every_route(rng: &mut StdRng) {
        for secret in secrets(rng) {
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
                ("text in a sentence", text(&format!("the key was {secret}, and it is long")).to_string()),
                ("xpub", parsed.as_ref().map(xpub).unwrap_or_default()),
                ("psbt", psbts.as_ref().map(|p| psbt(p)).unwrap_or_default()),
                ("device", redact::device("Jade", "Jade Plus", "1.2.3", "deadbeef", Some(&secret))),
            ];
            for (where_from, line) in routes {
                for piece in &pieces {
                    assert!(!line.contains(piece.as_str()), "a piece of a secret survived {where_from}: {line}");
                }
            }
        }
    }

    #[test]
    fn no_secret_survives_any_log_line() {
        let mut rng = StdRng::from_entropy();
        for _ in 0..32 {
            every_route(&mut rng);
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
        let p = Psbt::from_unsigned_tx(tx(&mut StdRng::from_seed([3u8; 32]))).unwrap();
        let line = psbt(&p);
        assert!(line.contains("1 in, 1 out"));
        assert!(line.contains("0 of 1 inputs signed"));
        assert!(!line.contains(&p.unsigned_tx.compute_txid().to_string()), "the txid is whole in {line}");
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