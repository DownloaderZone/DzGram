//! MTProto protocol glue. WarpCrypto handles AES; RustCrypto supplies hashes,
//! PBKDF2 and fixed-width Montgomery arithmetic.
use anyhow::{Result, bail, ensure};
use crypto_bigint::{
    U64, U256, U2048,
    modular::{FixedMontyForm as MontyForm, FixedMontyParams as MontyParams},
};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

pub fn random_array<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("OS randomness unavailable");
    bytes
}
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}
pub fn sha1(parts: &[&[u8]]) -> [u8; 20] {
    let mut h = Sha1::new();
    for part in parts {
        h.update(part)
    }
    h.finalize().into()
}
pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part)
    }
    h.finalize().into()
}
pub struct AuthKey {
    bytes: Zeroizing<[u8; 256]>,
    digest: [u8; 20],
}
impl AuthKey {
    pub fn from_bytes(bytes: [u8; 256]) -> Self {
        Self {
            digest: sha1(&[&bytes]),
            bytes: Zeroizing::new(bytes),
        }
    }
    pub fn as_bytes(&self) -> &[u8; 256] {
        &self.bytes
    }
    pub fn key_id(&self) -> [u8; 8] {
        self.digest[12..].try_into().unwrap()
    }
    pub fn calc_new_nonce_hash(&self, nonce: &[u8; 32], number: u8) -> [u8; 16] {
        sha1(&[nonce, &[number], &self.digest[..8]])[4..]
            .try_into()
            .unwrap()
    }
}

// Telegram production RSA public key (e = 65537). Verify its TL fingerprint in tests.
pub const PRODUCTION_FINGERPRINT: i64 = 0xd09d1d85de64fd85u64 as i64;
pub(crate) const MODULUS: U2048 = U2048::from_be_hex(concat!(
    "e8bb3305c0b52c6cf2afdf7637313489e63e05268e5badb601af417786472e5f",
    "93b85438968e20e6729a301c0afc121bf7151f834436f7fda680847a66bf64ac",
    "cec78ee21c0b316f0edafe2f41908da7bd1f4a5107638eeb67040ace472a14f9",
    "0d9f7c2b7def99688ba3073adb5750bb02964902a359fe745d8170e36876d4fd",
    "8a5d41b2a76cbff9a13267eb9580b2d06d10357448d20d9da2191cb5d8c93982",
    "961cdfdeda629e37f1fb09a0722027696032fe61ed663db7a37f6f263d370f69",
    "db53a0dc0a1748bdaaff6209d5645485e6e001d1953255757e4b8e42813347b1",
    "1da6ab500fd0ace7e6dfa3736199ccaf9397ed0745a427dcfa6cd67bcb1acff3"
));
fn xor(mut a: [u8; 32], b: [u8; 32]) -> [u8; 32] {
    for (x, y) in a.iter_mut().zip(b) {
        *x ^= y
    }
    a
}
/// Telegram RSA_PAD: https://core.telegram.org/mtproto/auth_key
pub fn rsa_pad(inner: &[u8], modulus: U2048) -> Result<[u8; 256]> {
    ensure!(inner.len() <= 144, "oversized inner data");
    ensure!(
        modulus.to_be_bytes()[0] >= 128 && modulus.to_be_bytes()[255] & 1 == 1,
        "invalid RSA public key"
    );
    let params = MontyParams::new(modulus.to_odd().unwrap());
    for _ in 0..32 {
        let mut block = random_array::<256>();
        block[32..32 + inner.len()].copy_from_slice(inner);
        let key = Zeroizing::new(random_array::<32>());
        let hash = sha256(&[&*key, &block[32..224]]);
        block[32..224].reverse();
        block[224..].copy_from_slice(&hash);
        warpcrypto::ige256_encrypt(&mut block[32..], &key, &[0; 32])?;
        let masked = xor(*key, sha256(&[&block[32..]]));
        block[..32].copy_from_slice(&masked);
        let input = U2048::from_be_slice(&block);
        if input < modulus {
            return Ok(MontyForm::new(&input, &params)
                .pow(&U64::from(65537u64))
                .retrieve()
                .to_be_bytes()
                .into());
        }
    }
    bail!("could not pad handshake")
}

// Pin the production safe prime used by DzGram instead of accepting arbitrary groups.
const PRIME: U2048 = U2048::from_be_hex(concat!(
    "C71CAEB9C6B1C9048E6C522F70F13F73980D40238E3E21C14934D037563D930F",
    "48198A0AA7C14058229493D22530F4DBFA336F6E0AC925139543AED44CCE7C37",
    "20FD51F69458705AC68CD4FE6B6B13ABDC9746512969328454F18FAF8C595F64",
    "2477FE96BB2A941D5BCD1D4AC8CC49880708FA9B378E3C4F3A9060BEE67CF9A4",
    "A4A695811051907E162753B56B0F6B410DBA74D8A84B2A14B3144E0EF1284754",
    "FD17ED950D5965B4B9DD46582DB1178D169C6BC465B0D6FF9CA3928FEF5B9AE4",
    "E418FC15E83EBEA0F87FA9FF5EED70050DED2849F47BF959D956850CE929851F",
    "0D8115F635B105EE2E4E15D04B2454BF6F4FADF034B10403119CD8E3B92FCC5B"
));
fn group(g: i32, p: &[u8]) -> Result<U2048> {
    ensure!(
        p == &PRIME.to_be_bytes()[..] && matches!(g, 3 | 4 | 7),
        "unsupported Telegram DH group"
    );
    Ok(U2048::from(g as u64))
}
fn public(v: &[u8]) -> Result<U2048> {
    ensure!(
        !v.is_empty() && v.len() <= 256,
        "invalid public value length"
    );
    let mut buf = [0; 256];
    buf[256 - v.len()..].copy_from_slice(v);
    let value = U2048::from_be_slice(&buf);
    ensure!(
        value > U2048::ZERO && value < PRIME,
        "public value outside group"
    );
    Ok(value)
}
fn check_dh(v: &U2048) -> Result<()> {
    let bound = U2048::ONE << 1984usize;
    ensure!(
        *v > bound && *v < PRIME.wrapping_sub(&bound),
        "unsafe DH value"
    );
    Ok(())
}
pub fn exchange(g: i32, p: &[u8], ga: &[u8]) -> Result<(AuthKey, [u8; 256])> {
    let generator = group(g, p)?;
    let remote = public(ga)?;
    check_dh(&remote)?;
    let params = MontyParams::new(PRIME.to_odd().unwrap());
    let secret = Zeroizing::new(U2048::from_be_slice(&random_array::<256>()));
    let local = MontyForm::new(&generator, &params).pow(&*secret).retrieve();
    check_dh(&local)?;
    let key = Zeroizing::new(MontyForm::new(&remote, &params).pow(&*secret).retrieve());
    Ok((
        AuthKey::from_bytes(key.to_be_bytes().into()),
        local.to_be_bytes().into(),
    ))
}

pub mod srp {
    use super::*;
    use crypto_bigint::U4096;
    use sha2::Sha512;
    pub struct Params<'a> {
        pub salt1: &'a [u8],
        pub salt2: &'a [u8],
        pub g: i32,
        pub p: &'a [u8],
        pub g_b: &'a [u8],
    }
    pub struct Answer {
        pub g_a: [u8; 256],
        pub m1: [u8; 32],
    }
    pub fn answer(params: &Params<'_>, password: &[u8]) -> Result<Answer> {
        prove(
            params,
            password,
            U2048::from_be_slice(&random_array::<256>()),
        )
    }
    fn password_hash(s1: &[u8], s2: &[u8], password: &[u8]) -> Zeroizing<U256> {
        let first = Zeroizing::new(sha256(&[s1, password, s1]));
        let second = Zeroizing::new(sha256(&[s2, &*first, s2]));
        let mut derived = Zeroizing::new([0; 64]);
        pbkdf2::pbkdf2_hmac::<Sha512>(&*second, s1, 100_000, &mut *derived);
        Zeroizing::new(U256::from_be_slice(&sha256(&[s2, &*derived, s2])))
    }
    pub fn verifier(
        g: i32,
        p: &[u8],
        s1: &[u8],
        s2: &[u8],
        password: &[u8],
    ) -> Result<Zeroizing<[u8; 256]>> {
        let generator = group(g, p)?;
        let modulus = MontyParams::new(PRIME.to_odd().unwrap());
        let hash = password_hash(s1, s2, password);
        Ok(Zeroizing::new(
            MontyForm::new(&generator, &modulus)
                .pow(&*hash)
                .retrieve()
                .to_be_bytes()
                .into(),
        ))
    }
    /// Telegram's SRP-6a variant: https://core.telegram.org/api/srp
    pub(super) fn prove(params: &Params<'_>, password: &[u8], a: U2048) -> Result<Answer> {
        let a = Zeroizing::new(a);
        let generator = group(params.g, params.p)?;
        let server = public(params.g_b)?;
        let modulus = MontyParams::new(PRIME.to_odd().unwrap());
        let g = MontyForm::new(&generator, &modulus);
        let local = g.pow(&*a).retrieve();
        check_dh(&local)?;
        let g_a: [u8; 256] = local.to_be_bytes().into();
        let b = server.to_be_bytes();
        let u = U256::from_be_slice(&sha256(&[&g_a, &b]));
        ensure!(u != U256::ZERO, "invalid SRP challenge");
        let (s1, s2) = (params.salt1, params.salt2);
        let x = password_hash(s1, s2, password);
        let padded_g = generator.to_be_bytes();
        let k: U2048 = U256::from_be_slice(&sha256(&[params.p, &padded_g])).resize();
        let base = MontyForm::new(&server, &modulus) - MontyForm::new(&k, &modulus) * g.pow(&*x);
        check_dh(&base.retrieve())?;
        let wide_u: U4096 = u.resize();
        let exponent = Zeroizing::new(wide_u.wrapping_mul(&*x).wrapping_add(&a.resize()));
        let shared = Zeroizing::new(<[u8; 256]>::from(
            base.pow(&*exponent).retrieve().to_be_bytes(),
        ));
        let m1 = sha256(&[
            &xor(sha256(&[params.p]), sha256(&[&padded_g])),
            &sha256(&[s1]),
            &sha256(&[s2]),
            &g_a,
            &b,
            &sha256(&[&*shared]),
        ]);
        Ok(Answer { g_a, m1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{storage::Store, tl};

    #[test]
    fn production_key_fingerprint_and_padding() -> Result<()> {
        let encoded = tl::pack(&MODULUS.to_be_bytes());
        let digest = sha1(&[&encoded, &tl::pack(&[1, 0, 1])]);
        assert_eq!(
            i64::from_le_bytes(digest[12..].try_into()?),
            PRODUCTION_FINGERPRINT
        );
        let ciphertext = rsa_pad(&[9; 96], MODULUS)?;
        assert!(U2048::from_be_slice(&ciphertext) < MODULUS);
        assert!(rsa_pad(&[0; 145], MODULUS).is_err());
        Ok(())
    }

    #[test]
    fn session_key_compatibility() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("fixture.dzsession");
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
        }
        let fixture = serde_json::json!({"version":1,"home":2,"keys":{"2":[tl::binary(&[42;256]),17]},"peers":{},"me":null,"updates":null});
        std::fs::write(&path, serde_json::to_vec(&fixture)?)?;
        let store = Store::open(Some(path.clone()))?;
        let (key, salt) = store.key(2).unwrap();
        assert_eq!(salt, 17);
        assert_eq!(key.key_id(), [149, 192, 183, 65, 238, 127, 66, 75]);
        assert_eq!(
            key.calc_new_nonce_hash(&[9; 32], 1),
            [
                160, 122, 40, 81, 59, 221, 217, 66, 42, 60, 0, 229, 145, 25, 55, 172
            ]
        );
        store.set_key(2, &key, salt)?;
        store.save(true)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path)?)?,
            fixture
        );
        Ok(())
    }

    #[test]
    fn rejects_untrusted_group_and_public_values() {
        let p = PRIME.to_be_bytes();
        assert!(exchange(3, &[0; 256], &[1; 256]).is_err());
        assert!(exchange(2, &p, &[1; 256]).is_err());
        assert!(exchange(3, &p, &[1]).is_err());
        assert!(exchange(3, &p, &p).is_err());
    }

    #[test]
    fn srp_matches_python_reference() -> Result<()> {
        // Synthetic fixture computed independently with Python hashlib and pow.
        let p = PRIME.to_be_bytes();
        let params = srp::Params {
            g: 3,
            p: &p,
            salt1: b"one",
            salt2: b"two",
            g_b: &[71; 256],
        };
        let proof = srp::prove(&params, b"example", U2048::from_be_slice(&[31; 256]))?;
        assert_eq!(
            &proof.m1[..],
            &U256::from_be_hex("711fe42479657576f5eef134859227d6893ec4297c717c3435af6ca28fb99f1c")
                .to_be_bytes()[..]
        );
        Ok(())
    }
}
