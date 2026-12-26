//! Telegram key negotiation using WarpCrypto IGE and tg-crypto's key exchange primitives.
use crate::{Result, tl::*, wire::Socket};
use anyhow::{Context, ensure};
use serde_json::{Value, json};
use tg_crypto::{AuthKey, constant_time_eq, dh, random_array, rsa, sha1};

fn check(v: &Value, expected: &str, nonce: &str, server: &str) -> Result<()> {
    ensure!(
        kind(v) == expected && v["nonce"] == nonce && v["server_nonce"] == server,
        "unexpected key exchange response"
    );
    Ok(())
}
pub async fn negotiate(socket: &mut Socket, dc: i32) -> Result<(AuthKey, i64)> {
    let nonce = binary(&random_array::<16>());
    let offer = socket
        .plain(json!({"_":"req_pq_multi","nonce":nonce}))
        .await?;
    let server = offer["server_nonce"].as_str().context("missing nonce")?;
    check(&offer, "resPQ", &nonce, server)?;
    let fingerprints = list(&offer["server_public_key_fingerprints"]);
    ensure!(
        fingerprints
            .iter()
            .any(|f| *f == rsa::PRODUCTION_FINGERPRINT),
        "unknown Telegram key"
    );
    let (public, fp) =
        rsa::find_key(&[rsa::PRODUCTION_FINGERPRINT]).context("missing Telegram public key")?;
    let pq = u64::from_be_bytes(
        bytes(&offer["pq"])?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid Telegram challenge"))?,
    );
    ensure!(
        pq > 3 && pq < i64::MAX as u64 && pq % 2 == 1,
        "invalid Telegram challenge"
    );
    let (p, q) = tokio::task::spawn_blocking(move || tg_crypto::factorize::factorize(pq)).await?;
    let (p, q) = (p.min(q), p.max(q));
    let p = binary(&u32::try_from(p)?.to_be_bytes());
    let q = binary(&u32::try_from(q)?.to_be_bytes());
    let new = random_array::<32>();
    let inner = encode(
        &json!({"_":"p_q_inner_data_dc","pq":offer["pq"],"p":p,"q":q,"nonce":nonce,"server_nonce":server,"new_nonce":binary(&new),"dc":dc}),
    )?;
    let params = socket
        .plain(
            json!({"_":"req_DH_params","nonce":nonce,"server_nonce":server,"p":p,"q":q,
        "public_key_fingerprint":fp,"encrypted_data":binary(&public.encrypt(&inner))}),
        )
        .await?;
    check(&params, "server_DH_params_ok", &nonce, server)?;
    let sn = bytes(&offer["server_nonce"])?;
    let a = sha1(&[&new, &sn]);
    let b = sha1(&[&sn, &new]);
    let c = sha1(&[&new, &new]);
    let key = [&a[..], &b[..12]].concat().try_into().unwrap();
    let iv = [&b[12..], &c[..], &new[..4]].concat().try_into().unwrap();
    let mut answer = bytes(&params["encrypted_answer"])?;
    ensure!(
        answer.len() >= 32 && answer.len().is_multiple_of(16),
        "invalid encrypted response"
    );
    warpcrypto::ige256_decrypt(&mut answer, &key, &iv)?;
    let mut cursor = Cursor::from_slice(&answer[20..]);
    let dh = cursor.object()?;
    ensure!(
        cursor.rest().len() < 16
            && constant_time_eq(&answer[..20], &sha1(&[&answer[20..20 + cursor.pos()]])),
        "invalid DH response digest"
    );
    check(&dh, "server_DH_inner_data", &nonce, server)?;
    socket.synchronize(num(&dh["server_time"])?);
    let g = num(&dh["g"])? as i32;
    let prime = bytes(&dh["dh_prime"])?;
    let ga = bytes(&dh["g_a"])?;
    ensure!(
        prime.len() == 256 && ga.len() <= 256,
        "invalid DH parameters"
    );
    let exchange = tokio::task::spawn_blocking(move || -> Result<_> {
        dh::check_params(g, &prime)?;
        Ok(dh::exchange(g, &prime, &ga, &random_array())?)
    })
    .await??;
    let auth = AuthKey::from_bytes(exchange.key);
    let body = encode(
        &json!({"_":"client_DH_inner_data","nonce":nonce,"server_nonce":server,"retry_id":0,"g_b":binary(&exchange.g_b)}),
    )?;
    let mut data = [&sha1(&[&body])[..], &body].concat();
    data.extend(&random_array::<16>()[..(16 - data.len() % 16) % 16]);
    warpcrypto::ige256_encrypt(&mut data, &key, &iv)?;
    let done=socket.plain(json!({"_":"set_client_DH_params","nonce":nonce,"server_nonce":server,"encrypted_data":binary(&data)})).await?;
    check(&done, "dh_gen_ok", &nonce, server)?;
    ensure!(
        constant_time_eq(
            &bytes(&done["new_nonce_hash1"])?,
            &auth.calc_new_nonce_hash(&new, 1)
        ),
        "invalid key confirmation"
    );
    Ok((
        auth,
        i64::from_le_bytes(new[..8].try_into()?) ^ i64::from_le_bytes(sn[..8].try_into()?),
    ))
}
