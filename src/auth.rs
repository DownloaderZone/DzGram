//! Telegram key negotiation using WarpCrypto and RustCrypto.
use crate::crypto::{self, AuthKey, constant_time_eq, random_array, sha1};
use crate::{Result, tl::*, wire::Socket};
use anyhow::{Context, ensure};
use serde_json::{Value, json};

fn check(v: &Value, expected: &str, nonce: &str, server: &str) -> Result<()> {
    ensure!(
        kind(v) == expected && v["nonce"] == nonce && v["server_nonce"] == server,
        "unexpected key exchange response"
    );
    Ok(())
}
pub async fn negotiate(socket: &mut Socket, dc: i32) -> Result<(AuthKey, i64)> {
    negotiate_with_keys(
        socket,
        dc,
        &[(crypto::PRODUCTION_FINGERPRINT, crypto::MODULUS)],
    )
    .await
}
pub(crate) async fn negotiate_with_keys(
    socket: &mut Socket,
    dc: i32,
    keys: &[(i64, crypto_bigint::U2048)],
) -> Result<(AuthKey, i64)> {
    let nonce = binary(&random_array::<16>());
    let offer = socket
        .plain(json!({"_":"req_pq_multi","nonce":nonce}))
        .await?;
    let server = offer["server_nonce"].as_str().context("missing nonce")?;
    check(&offer, "resPQ", &nonce, server)?;
    let fingerprints = list(&offer["server_public_key_fingerprints"]);
    let &(fp, modulus) = keys
        .iter()
        .find(|(fp, _)| fingerprints.iter().any(|f| f.as_i64() == Some(*fp)))
        .ok_or_else(|| anyhow::anyhow!("unknown Telegram key"))?;
    let pq = u64::from_be_bytes(
        bytes(&offer["pq"])?
            .try_into()
            .map_err(|_| anyhow::anyhow!("invalid Telegram challenge"))?,
    );
    ensure!(
        pq > 3 && pq < i64::MAX as u64 && pq % 2 == 1,
        "invalid Telegram challenge"
    );
    let parts = tokio::task::spawn_blocking(move || num_prime::nt_funcs::factorize64(pq)).await?;
    ensure!(
        parts.len() == 2 && parts.values().all(|&count| count == 1),
        "invalid Telegram challenge"
    );
    let p = *parts.first_key_value().unwrap().0;
    let q = *parts.last_key_value().unwrap().0;
    let p = binary(&u32::try_from(p)?.to_be_bytes());
    let q = binary(&u32::try_from(q)?.to_be_bytes());
    let new = random_array::<32>();
    let inner = encode(
        &json!({"_":"p_q_inner_data_dc","pq":offer["pq"],"p":p,"q":q,"nonce":nonce,"server_nonce":server,"new_nonce":binary(&new),"dc":dc}),
    )?;
    let params = socket
        .plain(
            json!({"_":"req_DH_params","nonce":nonce,"server_nonce":server,"p":p,"q":q,
        "public_key_fingerprint":fp,"encrypted_data":binary(&crypto::rsa_pad(&inner,modulus)?)}),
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
    let (auth, gb) =
        tokio::task::spawn_blocking(move || crypto::exchange(g, &prime, &ga)).await??;
    let body = encode(
        &json!({"_":"client_DH_inner_data","nonce":nonce,"server_nonce":server,"retry_id":0,"g_b":binary(&gb)}),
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
