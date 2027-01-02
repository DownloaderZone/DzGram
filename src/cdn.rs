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
// Bound origin round trips even if each reply supplies only a tiny valid range.
const MAX_HASH_REQUESTS_PER_BLOCK: usize = 16;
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
        let items = items.as_array().context("missing master file hashes")?;
        ensure!(items.len() <= 65536, "excessive master file hashes");
        for item in items {
            let offset = u64::try_from(num(&item["offset"])?)?;
            let len = usize::try_from(num(&item["limit"])?)?;
            ensure!(
                kind(item) == "fileHash"
                    && (1..=BLOCK).contains(&len)
                    && offset + len as u64 <= 1 << 32,
                "invalid master hash range"
            );
            let hash: [u8; 32] = bytes(&item["hash"])?
                .try_into()
                .map_err(|_| anyhow::anyhow!("invalid master digest"))?;
            if let Some(previous) = self.0.get(&offset) {
                ensure!(*previous == (len, hash), "conflicting master file hashes");
                continue;
            }
            ensure!(self.0.len() < 65536, "excessive master file hashes");
            if let Some((&start, (length, _))) = self.0.range(..offset).next_back() {
                ensure!(
                    start + *length as u64 <= offset,
                    "overlapping master file hashes"
                );
            }
            if let Some((&next, _)) = self.0.range(offset..).next() {
                ensure!(
                    offset + len as u64 <= next,
                    "overlapping master file hashes"
                );
            }
            self.0.insert(offset, (len, hash));
        }
        Ok(())
    }
    fn add_requested(&mut self, offset: u64, items: &V) -> Result<()> {
        self.add(items)?;
        ensure!(self.0.contains_key(&offset), "missing requested CDN hash");
        Ok(())
    }
    async fn verify_block<F: std::future::Future<Output = Result<V>>>(
        &mut self,
        offset: u64,
        data: &[u8],
        mut fetch: impl FnMut(u64) -> F,
    ) -> Result<()> {
        let mut checked = 0;
        let mut remaining = MAX_HASH_REQUESTS_PER_BLOCK;
        while checked < data.len() {
            let pos = offset + checked as u64;
            if !self.0.contains_key(&pos) {
                remaining = remaining.checked_sub(1).context("CDN hash request limit")?;
                let result = timeout(TIMEOUT, fetch(pos))
                    .await
                    .context("CDN hash request timeout")??;
                self.add_requested(pos, &result)?;
            }
            checked += self.verify(pos, &data[checked..])?;
        }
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
    offset: u64,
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
    let key: Zeroizing<[u8; 32]> = Zeroizing::new(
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
    let mut source = Remote {
        route,
        dc,
        keys,
        api: client.api_id(),
        conn: None,
    };
    let mut transfer = Transfer {
        client,
        origin,
        token,
        key,
        iv,
        hashes,
    };
    transfer.receive(&mut source, offset, size, file).await
}

trait Source {
    async fn block(&mut self, token: &str, offset: u64, limit: usize) -> Result<Vec<u8>>;
    fn reset(&mut self);
}
struct Remote {
    route: SocketAddrV4,
    dc: i32,
    api: i32,
    keys: Vec<(i64, U2048)>,
    conn: Option<CdnConnection>,
}
impl Source for Remote {
    async fn block(&mut self, token: &str, offset: u64, limit: usize) -> Result<Vec<u8>> {
        if self.conn.is_none() {
            self.conn = Some(CdnConnection::open(self.route, self.dc, self.api, &self.keys).await?);
        }
        self.conn
            .as_mut()
            .context("CDN unavailable")?
            .get(token, offset, limit)
            .await
    }
    fn reset(&mut self) {
        self.conn = None;
    }
}
struct Transfer<'a> {
    client: &'a Client,
    origin: i32,
    token: &'a str,
    key: Zeroizing<[u8; 32]>,
    iv: [u8; 16],
    hashes: Hashes,
}
impl Transfer<'_> {
    async fn receive(
        &mut self,
        source: &mut impl Source,
        mut offset: u64,
        size: u64,
        file: &mut File,
    ) -> Result<()> {
        let (client, origin, token, hashes) =
            (self.client, self.origin, self.token, &mut self.hashes);
        while offset < size {
            let limit = if offset.is_multiple_of(BLOCK as u64) {
                BLOCK
            } else {
                BLOCK / 2
            };
            let expected = limit.min((size - offset) as usize);
            let mut attempts = 0;
            let mut data = loop {
                let response = match timeout(TIMEOUT, source.block(token, offset, limit))
                    .await
                    .context("CDN request timeout")
                    .and_then(|r| r)
                {
                    Err(e)
                        if (crate::wire::transient(&e)
                            || matches!(
                                e.downcast_ref::<crate::TelegramError>(),
                                Some(crate::TelegramError::Transport(-404))
                            ))
                            && attempts < 2 =>
                    {
                        attempts += 1;
                        source.reset();
                        client.wait_for_transfer(attempts).await?;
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
            decrypt(&mut data, &self.key, self.iv, offset)?;
            hashes
                .verify_block(offset, &data, |pos| async move {
                    client
                        .rpc_at(
                            origin,
                            &json!({"_":"upload.getCdnFileHashes","file_token":token,"offset":pos}),
                        )
                        .await
                })
                .await?;
            file.write_all(&data).await?;
            offset += data.len() as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn hash_fetch_budget_and_timeout() {
        let mut hashes = Hashes::default();
        let mut calls = 0;
        let data = [42; MAX_HASH_REQUESTS_PER_BLOCK + 1];
        let err = hashes
            .verify_block(0, &data, |offset| {
                calls += 1;
                std::future::ready(Ok(json!([{"_":"fileHash","offset":offset,"limit":1,
                "hash":binary(&sha256(&[&[42]]))}])))
            })
            .await
            .unwrap_err();
        assert_eq!(calls, MAX_HASH_REQUESTS_PER_BLOCK);
        assert_eq!(err.to_string(), "CDN hash request limit");
        let err = hashes
            .verify_block(0, &data, |_| std::future::pending())
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "CDN hash request timeout");
    }
    #[tokio::test(start_paused = true)]
    async fn verified_blocks_survive_disconnect_and_reject_corruption() -> Result<()> {
        struct Fixture {
            reset: bool,
            corrupt: bool,
        }
        impl Source for Fixture {
            fn reset(&mut self) {
                self.reset = true
            }
            async fn block(&mut self, _: &str, offset: u64, limit: usize) -> Result<Vec<u8>> {
                if !self.reset {
                    bail!(crate::TelegramError::Disconnected)
                }
                let mut data = vec![42; if offset == 0 { limit } else { 37 }];
                decrypt(&mut data, &[7; 32], [0; 16], offset)?;
                if self.corrupt && offset > 0 {
                    data[0] ^= 1;
                }
                Ok([0xa99fca4fu32.to_le_bytes().to_vec(), pack(&data)].concat())
            }
        }
        let app = Client::open(1, "test".into(), None).await?;
        for corrupt in [false, true] {
            let mut source = Fixture {
                reset: false,
                corrupt,
            };
            let mut hashes = Hashes::default();
            for (offset, n) in [(0, BLOCK / 2), (BLOCK / 2, BLOCK / 2), (BLOCK, 37)] {
                hashes.add(&json!([{"_":"fileHash","offset":offset,"limit":n,"hash":binary(&sha256(&[&vec![42;n]]))}]))?;
            }
            let mut transfer = Transfer {
                client: &app,
                origin: 2,
                token: "AQ==",
                key: Zeroizing::new([7; 32]),
                iv: [0; 16],
                hashes,
            };
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("out");
            let mut file = File::create(&path).await?;
            let result = transfer
                .receive(&mut source, 0, (BLOCK + 37) as u64, &mut file)
                .await;
            file.flush().await?;
            if corrupt {
                assert_eq!(result.unwrap_err().to_string(), "CDN hash mismatch")
            } else {
                result?
            }
            assert_eq!(
                std::fs::read(path)?,
                vec![42; if corrupt { BLOCK } else { BLOCK + 37 }]
            );
        }
        app.close().await
    }
    #[test]
    fn missing_and_overlapping_ranges_fail() -> Result<()> {
        let mut hashes = Hashes::default();
        hashes.add(&json!([]))?;
        assert!(hashes.verify(0, b"data").is_err());
        let range = |offset: i32| json!([{"_":"fileHash","offset":offset,"limit":4,"hash":binary(&[0;32])}]);
        hashes.add(&range(4))?;
        assert!(hashes.add_requested(0, &range(4)).is_err());
        assert!(hashes.add_requested(0, &json!([])).is_err());
        hashes.add_requested(8, &range(8))?;
        assert!(hashes.add(&range(3)).is_err());
        assert!(hashes.add(&range(7)).is_err());
        assert!(hashes.verify(0, b"data").is_err());
        Ok(())
    }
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
