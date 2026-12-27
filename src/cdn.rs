//! Telegram CDN DCs supply ciphertext only. All routes, public keys, file
//! keys and expected hashes must originate from the authenticated master.
use crate::{
    Client, Result,
    crypto::{constant_time_eq, sha1, sha256},
    tl::*,
    wire::CdnConnection,
};
use anyhow::{Context, bail, ensure};
use crypto_bigint::U2048;
use serde_json::{Value as V, json};
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use tokio::{fs::File, io::AsyncWriteExt, time::timeout};
use zeroize::Zeroizing;

const BLOCK: usize = 1 << 20;
const TIMEOUT: Duration = Duration::from_secs(60);

// Strict subset of PKCS#1: 2048-bit positive modulus and exponent 65537,
// exactly the format supported by our MTProto RSA_PAD implementation.
fn public_key(pem: &str) -> Result<(i64, U2048)> {
    let body = pem
        .trim()
        .strip_prefix("-----BEGIN RSA PUBLIC KEY-----")
        .and_then(|p| p.strip_suffix("-----END RSA PUBLIC KEY-----"))
        .context("invalid CDN public key")?;
    let der = bytes(&V::String(body.split_ascii_whitespace().collect()))?;
    ensure!(
        der.len() == 270
            && der[..9] == [0x30, 0x82, 1, 10, 2, 0x82, 1, 1, 0]
            && der[265..] == [2, 3, 1, 0, 1]
            && der[9] >= 128
            && der[264] & 1 == 1,
        "unsupported CDN public key"
    );
    let n = &der[9..265];
    let digest = sha1(&[&pack(n), &pack(&[1, 0, 1])]);
    Ok((
        i64::from_le_bytes(digest[12..].try_into()?),
        U2048::from_be_slice(n),
    ))
}

fn endpoint(config: &V, dc: i32) -> Result<SocketAddrV4> {
    ensure!(
        kind(config) == "config" && config["test_mode"] == false,
        "invalid CDN routing source"
    );
    list(&config["dc_options"])
        .iter()
        .find_map(|v| {
            if kind(v) != "dcOption"
                || v["id"] != dc
                || v["cdn"] != true
                || v["ipv6"] == true
                || v["tcpo_only"] == true
                || !v["secret"].is_null()
            {
                return None;
            }
            let ip = v["ip_address"].as_str()?.parse::<Ipv4Addr>().ok()?;
            let port = u16::try_from(v["port"].as_u64()?).ok()?;
            if port == 0 || !crate::wire::public_route(ip) {
                return None;
            }
            Some(SocketAddrV4::new(ip, port))
        })
        .context("no direct IPv4 CDN route")
}

#[derive(Default)]
struct Hashes(BTreeMap<u64, (usize, [u8; 32])>);
impl Hashes {
    fn add(&mut self, items: &V) -> Result<()> {
        for item in items.as_array().context("missing master file hashes")? {
            let offset = u64::try_from(num(&item["offset"])?)?;
            let len = usize::try_from(num(&item["limit"])?)?;
            ensure!(
                kind(item) == "fileHash" && (1..=BLOCK).contains(&len),
                "invalid master hash range"
            );
            let hash: [u8; 32] = bytes(&item["hash"])?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid master digest"))?;
            if let Some(previous) = self.0.insert(offset, (len, hash)) {
                ensure!(previous == (len, hash), "conflicting master file hashes");
            }
        }
        ensure!(self.0.len() <= 65536, "excessive master file hashes");
        Ok(())
    }
    fn verify(&mut self, offset: u64, part: &[u8]) -> Result<usize> {
        let (len, expected) = self.0.remove(&offset).context("missing master digest")?;
        let data = part.get(..len).context("truncated CDN hash range")?;
        ensure!(
            constant_time_eq(&sha256(&[data]), &expected),
            "CDN hash mismatch"
        );
        Ok(len)
    }
}
fn decrypt(data: &mut [u8], key: &[u8; 32], mut iv: [u8; 16], offset: u64) -> Result<()> {
    ensure!(offset.is_multiple_of(16), "unaligned CDN offset");
    iv[12..].copy_from_slice(&u32::try_from(offset / 16)?.to_be_bytes());
    warpcrypto::ctr256(data, key, &mut iv, &mut 0);
    Ok(())
}

pub(crate) async fn download(
    client: &Client,
    origin: i32,
    redirect: V,
    mut offset: u64,
    size: u64,
    file: &mut File,
) -> Result<()> {
    let dc = i32::try_from(num(&redirect["dc_id"])?)?;
    ensure!(
        dc > 0 && offset < size && size <= 1 << 32,
        "invalid CDN redirect"
    );
    let token = redirect["file_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .context("missing CDN token")?;
    let key = Zeroizing::new(
        bytes(&redirect["encryption_key"])?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid CDN key"))?,
    );
    let iv = bytes(&redirect["encryption_iv"])?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid CDN IV"))?;
    let mut hashes = Hashes::default();
    hashes.add(&redirect["file_hashes"])?;
    let route = endpoint(&client.invoke(&json!({"_":"help.getConfig"})).await?, dc)?;
    let config = client.invoke(&json!({"_":"help.getCdnConfig"})).await?;
    ensure!(kind(&config) == "cdnConfig", "unexpected CDN key source");
    let keys: Vec<_> = list(&config["public_keys"])
        .iter()
        .filter(|k| kind(k) == "cdnPublicKey" && k["dc_id"] == dc)
        .filter_map(|k| public_key(k["public_key"].as_str()?).ok())
        .collect();
    ensure!(!keys.is_empty(), "no trusted key for CDN");
    let mut conn = None;
    while offset < size {
        let limit = if offset.is_multiple_of(BLOCK as u64) {
            BLOCK
        } else {
            BLOCK / 2
        };
        let expected = limit.min((size - offset) as usize);
        let mut attempts = 0;
        let mut data = loop {
            if conn.is_none() {
                conn = Some(
                    timeout(
                        TIMEOUT,
                        CdnConnection::open(route, dc, client.api_id(), &keys),
                    )
                    .await??,
                );
            }
            let response =
                match timeout(TIMEOUT, conn.as_mut().unwrap().get(token, offset, limit)).await? {
                    Err(e) if e.to_string() == "Telegram transport error -404" && attempts < 2 => {
                        attempts += 1;
                        conn = None;
                        continue;
                    }
                    other => other?,
                };
            let mut c = Cursor::from_slice(&response);
            let tag = c.int()? as u32;
            let payload = c.blob()?;
            ensure!(c.rest().is_empty(), "trailing CDN data");
            match tag {
                0xa99fca4f => {
                    ensure!(payload.len() == expected, "incomplete CDN file");
                    break payload.to_vec();
                }
                0xeea8e46e if attempts < 2 && (1..=4096).contains(&payload.len()) => {
                    attempts += 1;
                    let result = client
                        .rpc_at(
                            origin,
                            &json!({"_":"upload.reuploadCdnFile","file_token":token,
                        "request_token":binary(payload)}),
                        )
                        .await?;
                    hashes.add(&result)?;
                }
                _ => bail!("unexpected CDN response"),
            }
        };
        decrypt(&mut data, &key, iv, offset)?;
        let mut checked = 0;
        while checked < data.len() {
            let pos = offset + checked as u64;
            if !hashes.0.contains_key(&pos) {
                let result = client
                    .rpc_at(
                        origin,
                        &json!({"_":"upload.getCdnFileHashes","file_token":token,"offset":pos}),
                    )
                    .await?;
                hashes.add(&result)?;
            }
            checked += hashes.verify(pos, &data[checked..])?;
        }
        file.write_all(&data).await?;
        offset += data.len() as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolated_routes_and_keys() -> Result<()> {
        let mut config = json!({"_":"config","test_mode":false,"dc_options":[
            {"_":"dcOption","id":9,"ip_address":"149.154.167.90","port":443},
            {"_":"dcOption","id":9,"cdn":true,"ip_address":"127.0.0.1","port":443}]});
        assert!(endpoint(&config, 9).is_err());
        config["dc_options"][0]["cdn"] = json!(true);
        assert_eq!(endpoint(&config, 9)?.port(), 443);
        assert!(endpoint(&config, 8).is_err());
        for ip in [
            "100.64.0.1",
            "192.0.2.1",
            "198.19.0.1",
            "240.1.2.3",
            "0.1.2.3",
        ] {
            config["dc_options"][0]["ip_address"] = json!(ip);
            assert!(endpoint(&config, 9).is_err());
        }
        let mut der = vec![0x30, 0x82, 1, 10, 2, 0x82, 1, 1, 0];
        der.extend_from_slice(&crate::crypto::MODULUS.to_be_bytes());
        der.extend([2, 3, 1, 0, 1]);
        let pem = |b: &[u8]| {
            format!(
                "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----",
                binary(b)
            )
        };
        assert_eq!(
            public_key(&pem(&der))?.0,
            crate::crypto::PRODUCTION_FINGERPRINT
        );
        assert!(public_key(&pem(&der[..269])).is_err());
        Ok(())
    }
    #[test]
    fn checked_ranges_and_random_access() -> Result<()> {
        let mut data = vec![42; BLOCK + 17];
        let key = [5; 32];
        let mut iv = [3; 16];
        iv[12..].fill(0);
        warpcrypto::ctr256(&mut data, &key, &mut iv, &mut 0);
        let offset = BLOCK as u64;
        let part = &mut data[BLOCK..];
        decrypt(part, &key, [3; 16], offset)?;
        assert_eq!(part, &[42; 17]);
        let items =
            json!([{"_":"fileHash","offset":offset,"limit":17,"hash":binary(&sha256(&[part]))}]);
        let mut hashes = Hashes::default();
        hashes.add(&items)?;
        assert_eq!(hashes.verify(offset, part)?, 17);
        assert!(hashes.verify(offset, part).is_err());
        hashes.add(&items)?;
        part[0] ^= 1;
        assert!(hashes.verify(offset, part).is_err());
        hashes.add(&items)?;
        assert!(hashes.verify(offset, &part[..16]).is_err());
        Ok(())
    }
}
