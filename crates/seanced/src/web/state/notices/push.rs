//! Web push: what is sent to a browser through its vendor, which cannot read it.
//!
//! The payload is encrypted to the browser (RFC 8291, in the encoding of RFC 8188), and the request is signed with a key
//! of this installation's own (VAPID, RFC 8292), made when a browser first subscribes and kept sealed. A browser takes
//! nothing signed with another.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{ECDH_P256, PrivateKey, UnparsedPublicKey, agree};
use aws_lc_rs::hkdf::{HKDF_SHA256, KeyType, Prk, Salt};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::StatusCode;
use url::Url;

use crate::crypto::Sealer;
use crate::db::{self, Db, PushTo};

/// How long a vendor keeps a notification for a browser that is not running.
const TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a signature is good for. A vendor refuses one of more than a day.
const SIGNED_FOR: chrono::Duration = chrono::Duration::hours(12);
/// Who a vendor may write to about what is sent, which it asks for.
const CONTACT: &str = "https://github.com/radiosilence/seanced";
/// The size of a record, of which there is one. The most every vendor takes.
const RECORD: u32 = 4096;
/// The longest payload that fits in it, after its header, its tag and the mark at its end.
pub const LONGEST: usize = RECORD as usize - 86 - 16 - 1;

/// What signs what is sent.
pub struct Key(EcdsaKeyPair);

impl Key {
    /// The installation's key, made if there is none, or none that `sealer` opens.
    pub async fn of(db: &Db, sealer: &Sealer) -> Result<Self> {
        if let Some(sealed) = db::push_key(db).await? {
            let opened = sealer.open(&sealed).and_then(|key| {
                let key = URL_SAFE_NO_PAD.decode(key)?;
                Self::from_pkcs8(&key)
            });
            match opened {
                Ok(key) => return Ok(key),
                Err(e) => tracing::warn!(
                    error = %e,
                    "the key for web push does not open; making another, which browsers have to subscribe to again"
                ),
            }
        }
        let made =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(|_| anyhow!("could not make a key"))?;
        let sealed = sealer.seal(&URL_SAFE_NO_PAD.encode(made.as_ref()));
        db::set_push_key(db, sealed).await?;
        Self::from_pkcs8(made.as_ref())
    }

    fn from_pkcs8(key: &[u8]) -> Result<Self> {
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, key)
            .map(Self)
            .map_err(|e| anyhow!("not a key: {e}"))
    }

    /// The half that a browser subscribes with.
    pub fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0.public_key())
    }

    /// The `Authorization` of a request to `endpoint`.
    fn signs(&self, endpoint: &Url) -> Result<String> {
        let expires = (chrono::Utc::now() + SIGNED_FOR).timestamp();
        let claims = serde_json::json!({
            "aud": endpoint.origin().ascii_serialization(),
            "exp": expires,
            "sub": CONTACT,
        });
        let token = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = self
            .0
            .sign(&SystemRandom::new(), token.as_bytes())
            .map_err(|_| anyhow!("could not sign"))?;
        let signature = URL_SAFE_NO_PAD.encode(signature);
        Ok(format!("vapid t={token}.{signature}, k={}", self.public()))
    }
}

/// How a vendor answered.
#[derive(Debug, PartialEq)]
pub enum Sent {
    Taken,
    /// The browser no longer has the subscription, or it was made with another key.
    Gone,
    /// It may take it later: how it answered, or why it could not be asked.
    Later(String),
}

/// Sends `payload` to one browser.
pub async fn send(http: &reqwest::Client, key: &Key, to: &PushTo, payload: &[u8]) -> Result<Sent> {
    let endpoint = Url::parse(&to.endpoint)?;
    let mut salt = [0; 16];
    aws_lc_rs::rand::fill(&mut salt).map_err(|_| anyhow!("no randomness"))?;
    let ours = PrivateKey::generate(&ECDH_P256).map_err(|_| anyhow!("could not make a key"))?;
    let answer = http
        .post(endpoint.clone())
        .header("ttl", TTL.as_secs())
        .header("urgency", "high")
        .header("content-encoding", "aes128gcm")
        .header("content-type", "application/octet-stream")
        .header("authorization", key.signs(&endpoint)?)
        .body(encrypt(payload, to, &ours, salt)?)
        .send()
        .await
        .map_err(reqwest::Error::without_url);
    let answer = match answer {
        Ok(answer) => answer,
        Err(e) => return Ok(Sent::Later(format!("{:#}", anyhow!(e)))),
    };
    match answer.status() {
        s if s.is_success() => Ok(Sent::Taken),
        StatusCode::NOT_FOUND | StatusCode::GONE | StatusCode::FORBIDDEN => Ok(Sent::Gone),
        s if s == StatusCode::TOO_MANY_REQUESTS || s.is_server_error() => {
            Ok(Sent::Later(s.to_string()))
        }
        s => Err(anyhow!("refused: {s}")),
    }
}

/// A length for `Prk::expand`, which takes no number.
struct Length(usize);

impl KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand<const N: usize>(prk: &Prk, info: &[&[u8]]) -> Result<[u8; N]> {
    let mut out = [0; N];
    prk.expand(info, Length(N))
        .and_then(|okm| okm.fill(&mut out))
        .map_err(|_| anyhow!("could not derive a key"))?;
    Ok(out)
}

/// `payload` for the browser alone, as the body of a request.
fn encrypt(payload: &[u8], to: &PushTo, ours: &PrivateKey, salt: [u8; 16]) -> Result<Vec<u8>> {
    ensure!(payload.len() <= LONGEST, "too long to send");
    let public = ours
        .compute_public_key()
        .map_err(|_| anyhow!("could not make a key"))?;
    let theirs = UnparsedPublicKey::new(&ECDH_P256, &to.p256dh);
    let shared = agree(ours, theirs, anyhow!("not a browser's key"), |secret| {
        let prk = Salt::new(HKDF_SHA256, &to.auth).extract(secret);
        expand::<32>(&prk, &[b"WebPush: info\0", &to.p256dh, public.as_ref()])
    })?;
    let prk = Salt::new(HKDF_SHA256, &salt).extract(&shared);
    let key: [u8; 16] = expand(&prk, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce: [u8; 12] = expand(&prk, &[b"Content-Encoding: nonce\0"])?;

    // The payload, and a mark that no record follows.
    let mut sealed = [payload, &[2]].concat();
    UnboundKey::new(&AES_128_GCM, &key)
        .map(LessSafeKey::new)
        .and_then(|key| {
            let nonce = Nonce::assume_unique_for_key(nonce);
            key.seal_in_place_append_tag(nonce, Aad::empty(), &mut sealed)
        })
        .map_err(|_| anyhow!("could not encrypt"))?;
    let length = u8::try_from(public.as_ref().len()).context("an odd key")?;
    Ok([
        &salt[..],
        &RECORD.to_be_bytes(),
        &[length],
        public.as_ref(),
        &sealed,
    ]
    .concat())
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::ECDSA_P256_SHA256_FIXED;

    use super::*;

    fn bytes(b64: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(b64).unwrap()
    }

    /// The example of RFC 8291, section 5 and appendix A.
    #[test]
    fn a_payload_is_encrypted_as_the_standard_has_it() {
        let to = PushTo {
            endpoint: String::new(),
            name: String::new(),
            browser: Vec::new(),
            p256dh: bytes(
                "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            ),
            auth: bytes("BTBZMqHH6r4Tts7J_aSIgg"),
            without: Vec::new(),
        };
        let ours = bytes("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
        let ours = PrivateKey::from_private_key(&ECDH_P256, &ours).unwrap();
        let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let sealed = encrypt(
            b"When I grow up, I want to be a watermelon",
            &to,
            &ours,
            salt,
        );
        assert_eq!(
            URL_SAFE_NO_PAD.encode(sealed.unwrap()),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[tokio::test]
    async fn a_key_is_made_once_and_signs_for_the_vendor_it_is_sent_to() {
        let db = Db::memory().await;
        let sealer = Sealer::new(&[1; 32]);
        let key = Key::of(&db, &sealer).await.unwrap();
        let again = Key::of(&db, &sealer).await.unwrap();
        assert_eq!(key.public(), again.public());

        let endpoint = Url::parse("https://push.example:8443/a/b?c").unwrap();
        let signed = key.signs(&endpoint).unwrap();
        let (token, public) = signed
            .strip_prefix("vapid t=")
            .and_then(|s| s.split_once(", k="))
            .unwrap();
        let (says, signature) = token.rsplit_once('.').unwrap();
        aws_lc_rs::signature::UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, bytes(public))
            .verify(says.as_bytes(), &bytes(signature))
            .unwrap();
        let claims = says.split_once('.').unwrap().1;
        let claims: serde_json::Value = serde_json::from_slice(&bytes(claims)).unwrap();
        assert_eq!(claims["aud"], "https://push.example:8443");
    }

    #[tokio::test]
    async fn a_key_that_does_not_open_is_replaced_with_what_was_made_for_it() {
        let db = Db::memory().await;
        let key = Key::of(&db, &Sealer::new(&[1; 32])).await.unwrap();
        let to = PushTo {
            endpoint: "https://push.example/a".into(),
            name: String::new(),
            browser: vec![1],
            p256dh: vec![2],
            auth: vec![3],
            without: Vec::new(),
        };
        db::keep_push(&db, to.clone()).await.unwrap();
        assert_eq!(db::push_to_all(&db).await.unwrap(), [to]);
        let other = Key::of(&db, &Sealer::new(&[2; 32])).await.unwrap();
        assert_ne!(key.public(), other.public());
        assert_eq!(db::push_to_all(&db).await.unwrap(), []);
    }
}
