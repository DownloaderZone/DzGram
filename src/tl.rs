//! Layer schema interpreter. Binary fields use base64 in the dynamic representation.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value as V, json};
use std::{collections::HashMap, sync::LazyLock};

pub const LAYER: i32 = 238;
const VECTOR: u32 = 0x1cb5c415;
struct Field {
    name: &'static str,
    kind: &'static str,
    flag: Option<(&'static str, u32)>,
}
struct Def {
    name: &'static str,
    function: bool,
    result: &'static str,
    fields: Vec<Field>,
}
#[derive(Default)]
struct Schema {
    ids: HashMap<&'static str, u32>,
    defs: HashMap<u32, Def>,
}
static SCHEMA: LazyLock<Schema> = LazyLock::new(|| {
    let mut schema = Schema::default();
    let mut function = false;
    for line in include_str!("api.tl")
        .lines()
        .chain(include_str!("auth_key.tl").lines())
    {
        match line.trim() {
            "---functions---" => function = true,
            "---types---" => function = false,
            _ => {}
        }
        let Some((left, result)) = line.trim().split_once(" = ") else {
            continue;
        };
        let mut words = left.split_whitespace();
        let Some((name, id)) = words.next().and_then(|s| s.split_once('#')) else {
            continue;
        };
        let id = u32::from_str_radix(id, 16).expect("schema constructor");
        let mut fields = vec![];
        for word in words.filter(|w| !w.starts_with('{')) {
            let Some((name, ty)) = word.split_once(':') else {
                continue;
            };
            let (flag, kind) = if let Some((f, k)) = ty.split_once('?') {
                let (group, n) = f.split_once('.').unwrap();
                (Some((group, 1u32 << n.parse::<u32>().unwrap())), k)
            } else {
                (None, ty)
            };
            fields.push(Field { name, kind, flag });
        }
        schema.ids.insert(name, id);
        schema.defs.insert(
            id,
            Def {
                name,
                function,
                fields,
                result: result.trim_end_matches(';'),
            },
        );
    }
    schema
});
pub fn name_for_id(id: u32) -> &'static str {
    SCHEMA.defs.get(&id).map_or("(unknown)", |d| d.name)
}
pub(crate) fn is_update(id: u32) -> bool {
    SCHEMA
        .defs
        .get(&id)
        .is_some_and(|def| !def.function && matches!(def.result, "Updates" | "Update"))
}
pub fn binary(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}
pub fn bytes(v: &V) -> Result<Vec<u8>> {
    Ok(STANDARD.decode(v.as_str().context("missing binary value")?)?)
}
pub fn kind(v: &V) -> &str {
    v["_"].as_str().unwrap_or_default()
}
pub fn num(v: &V) -> Result<i64> {
    v.as_i64().context("expected integer")
}
pub fn list(v: &V) -> &[V] {
    v.as_array().map_or(&[], Vec::as_slice)
}
pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut out = if data.len() < 254 {
        vec![data.len() as u8]
    } else {
        ((data.len() as u32) << 8 | 254).to_le_bytes().to_vec()
    };
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}
pub struct Cursor<'a> {
    data: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    pub fn from_slice(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }
    pub fn pos(&self) -> usize {
        self.at
    }
    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.at..]
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let part = self.rest().get(..n).context("truncated TL data")?;
        self.at += n;
        Ok(part)
    }
    pub fn int(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into()?))
    }
    pub fn long(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into()?))
    }
    pub fn blob(&mut self) -> Result<&'a [u8]> {
        let first = self.take(1)?[0];
        let len = match first {
            255 => bail!("bad length"),
            254 => {
                let b = self.take(3)?;
                u32::from_le_bytes([b[0], b[1], b[2], 0]) as usize
            }
            n => n as usize,
        };
        let b = self.take(len)?;
        self.take((4 - self.at % 4) % 4)?;
        Ok(b)
    }
    pub fn string(&mut self) -> Result<String> {
        Ok(String::from_utf8(self.blob()?.to_vec())?)
    }
    fn read(&mut self, ty: &str, depth: usize) -> Result<V> {
        ensure!(depth < 64, "TL nesting limit");
        Ok(match ty {
            "int" => json!(self.int()?),
            "long" => json!(self.long()?),
            "double" => json!(f64::from_bits(self.long()? as u64)),
            "int128" => json!(binary(self.take(16)?)),
            "int256" => json!(binary(self.take(32)?)),
            "string" => json!(self.string()?),
            "bytes" => json!(binary(self.blob()?)),
            "true" => V::Bool(true),
            _ => {
                let id = self.int()? as u32;
                if id == VECTOR {
                    let item = ty.strip_prefix("Vector<").and_then(|s| s.strip_suffix('>'));
                    ensure!(ty.is_empty() || item.is_some(), "expected {ty}, got vector");
                    let count = self.int()? as usize;
                    ensure!(
                        count <= 100_000 && count <= self.rest().len() / 4,
                        "invalid vector length"
                    );
                    let item = item.unwrap_or("");
                    let mut items = Vec::new();
                    for _ in 0..count {
                        items.push(self.read(item, depth + 1)?);
                    }
                    return Ok(V::Array(items));
                }
                let def = SCHEMA
                    .defs
                    .get(&id)
                    .with_context(|| format!("unknown TL constructor {id:#x}"))?;
                ensure!(
                    ty.is_empty()
                        || (ty == "!X" && def.function)
                        || (!def.function && def.result == ty),
                    "expected {ty}, got {}",
                    def.name
                );
                if matches!(def.name, "boolTrue" | "boolFalse") {
                    return Ok(V::Bool(def.name == "boolTrue"));
                }
                let mut value = json!({"_":def.name});
                let mut flags = HashMap::new();
                for f in &def.fields {
                    if f.kind == "#" {
                        flags.insert(f.name, self.int()? as u32);
                        continue;
                    }
                    if let Some((group, mask)) = f.flag
                        && flags.get(group).copied().unwrap_or(0) & mask == 0
                    {
                        continue;
                    }
                    value[f.name] = self.read(f.kind, depth + 1)?;
                }
                value
            }
        })
    }
    pub fn object(&mut self) -> Result<V> {
        self.read("", 0)
    }
}
pub fn decode(data: &[u8]) -> Result<V> {
    decode_as(data, "")
}
fn function(method: &str) -> Result<&'static Def> {
    SCHEMA
        .ids
        .get(method)
        .map(|id| &SCHEMA.defs[id])
        .filter(|def| def.function)
        .context("expected a TL function")
}
// Generic wrappers inherit the result of the innermost serialized query.
// Resolve before dispatch so an invalid wrapper never sends a mutation.
pub(crate) fn reply_method(method: &str, body: &[u8]) -> Result<&'static str> {
    let mut def = function(method)?;
    if def.result == "X" {
        let request = decode_as(body, "!X")?;
        let mut inner = &request;
        while def.result == "X" {
            inner = &inner["query"];
            def = function(kind(inner))?;
        }
    }
    Ok(def.name)
}
pub(crate) fn decode_reply(data: &[u8], method: &str) -> Result<V> {
    let result = function(method)?.result;
    ensure!(result != "X", "unresolved TL result");
    decode_as(data, result)
}
fn decode_as(data: &[u8], ty: &str) -> Result<V> {
    let mut cursor = Cursor::from_slice(data);
    let value = cursor.read(ty, 0)?;
    ensure!(cursor.rest().is_empty(), "trailing TL data");
    Ok(value)
}
pub fn encode(value: &V) -> Result<Vec<u8>> {
    encode_bounded(value, 16 << 20)
}
pub fn request(value: &V) -> Result<Vec<u8>> {
    encode_bounded(value, 1 << 20)
}
/// The API schema used by both the wire codec and the Python raw constructors.
pub fn api_schema() -> &'static str {
    include_str!("api.tl")
}
#[test]
fn update_dispatch_uses_schema_types() {
    for name in [
        "updates",
        "updateShort",
        "updateNewMessage",
        "updatesTooLong",
    ] {
        assert!(is_update(SCHEMA.ids[name]));
    }
    for name in [
        "updates.state",
        "updates.getState",
        "updates.difference",
        "messages.sendMessage",
    ] {
        assert!(!is_update(SCHEMA.ids[name]));
    }
}
#[test]
fn wrapped_reply_contract() -> Result<()> {
    let inner = request(&json!({"_":"contacts.getContactIDs","hash":0}))?;
    let nested = request(&json!({"_":"invokeWithoutUpdates","query":binary(&inner)}))?;
    let body = request(&json!({"_":"invokeWithLayer","layer":LAYER,"query":binary(&nested)}))?;
    let method = reply_method("invokeWithLayer", &body)?;
    assert_eq!(method, "contacts.getContactIDs");
    assert!(decode_reply(&encode(&json!({"_":"boolTrue"}))?, method).is_err());
    assert!(reply_method("boolTrue", &[]).is_err());
    assert!(reply_method("invokeWithLayer", &body[..body.len() - 1]).is_err());
    Ok(())
}
#[test]
fn reject_wrong_reply_types() -> Result<()> {
    let yes = encode(&json!({"_":"boolTrue"}))?;
    let user = encode(&json!({"_":"userEmpty","id":7}))?;
    let vector = [
        VECTOR.to_le_bytes().to_vec(),
        1u32.to_le_bytes().to_vec(),
        user.clone(),
    ]
    .concat();
    assert_eq!(decode_reply(&yes, "auth.resetAuthorizations")?, true);
    assert_eq!(decode_reply(&vector, "users.getUsers")?[0]["id"], 7);
    assert!(decode_reply(&yes, "updates.getState").is_err());
    assert!(decode_reply(&user, "auth.resetAuthorizations").is_err());
    assert!(decode_reply(&vector, "updates.getState").is_err());
    assert!(decode_reply(&user, "users.getUsers").is_err());
    assert!(decode_reply(&vector, "account.getAllSecureValues").is_err());
    let method = request(&json!({"_":"auth.resetAuthorizations"}))?;
    assert!(decode_reply(&method, "auth.resetAuthorizations").is_err());
    let nested = encode(&json!({"_":"updateUserStatus","user_id":7,"status":{"_":"boolTrue"}}))?;
    assert!(decode(&nested).is_err());
    Ok(())
}
#[test]
fn typed_vector_reply() -> Result<()> {
    let data = [
        VECTOR.to_le_bytes(),
        1u32.to_le_bytes(),
        77u32.to_le_bytes(),
    ]
    .concat();
    assert_eq!(decode_reply(&data, "contacts.getContactIDs")?, json!([77]));
    assert!(decode_reply(&data, "photos.deletePhotos").is_err());
    Ok(())
}
fn encode_bounded(value: &V, limit: usize) -> Result<Vec<u8>> {
    let mut out = vec![];
    write(&mut out, "", value, limit, 0)?;
    Ok(out)
}
fn write(out: &mut Vec<u8>, ty: &str, v: &V, limit: usize, depth: usize) -> Result<()> {
    ensure!(depth < 64, "TL nesting limit");
    let remaining = limit.checked_sub(out.len()).context("TL size limit")?;
    if matches!(ty, "bytes" | "int128" | "int256" | "!X") {
        ensure!(
            v.as_str().context("missing binary value")?.len() <= remaining.div_ceil(3) * 4,
            "oversized binary input"
        );
    }
    match ty {
        "int" => out.extend(i32::try_from(num(v)?)?.to_le_bytes()),
        "long" => out.extend(num(v)?.to_le_bytes()),
        "double" => out.extend(v.as_f64().context("expected double")?.to_le_bytes()),
        "string" | "bytes" => {
            let decoded;
            let data = if ty == "bytes" {
                decoded = bytes(v)?;
                &decoded[..]
            } else {
                v.as_str().context("expected string")?.as_bytes()
            };
            ensure!(
                data.len() < 1 << 24 && data.len() <= remaining,
                "oversized TL field"
            );
            out.extend(pack(data))
        }
        "int128" | "int256" | "!X" => {
            let data = bytes(v)?;
            ensure!(
                ty == "!X" || data.len() == if ty == "int128" { 16 } else { 32 },
                "invalid fixed size"
            );
            out.extend(data)
        }
        "Bool" => out.extend(
            if v.as_bool().context("expected bool")? {
                0x997275b5u32
            } else {
                0xbc799737
            }
            .to_le_bytes(),
        ),
        "true" => {}
        s if s.starts_with("Vector<") => {
            let items = v.as_array().context("expected vector")?;
            ensure!(items.len() <= 100_000, "invalid vector length");
            out.extend(VECTOR.to_le_bytes());
            out.extend(i32::try_from(items.len())?.to_le_bytes());
            for item in items {
                write(out, &s[7..s.len() - 1], item, limit, depth + 1)?;
            }
        }
        _ => {
            let id = SCHEMA
                .ids
                .get(kind(v))
                .with_context(|| format!("unknown TL name {}", kind(v)))?;
            let def = &SCHEMA.defs[id];
            out.extend(id.to_le_bytes());
            let mut flags = HashMap::new();
            for f in &def.fields {
                if let Some((group, mask)) = f.flag
                    && !v[f.name].is_null()
                    && (f.kind != "true" || v[f.name] == true)
                {
                    *flags.entry(group).or_insert(0u32) |= mask;
                }
            }
            for f in &def.fields {
                if f.kind == "#" {
                    out.extend(flags.get(f.name).copied().unwrap_or(0).to_le_bytes());
                    continue;
                }
                if let Some((group, mask)) = f.flag
                    && flags.get(group).copied().unwrap_or(0) & mask == 0
                {
                    continue;
                }
                write(out, f.kind, &v[f.name], limit, depth + 1)
                    .with_context(|| format!("{}.{}", def.name, f.name))?;
            }
        }
    }
    ensure!(out.len() <= limit, "TL size limit");
    Ok(())
}

#[test]
fn request_limits() {
    let big = json!({"_":"auth.importLoginToken","token":binary(&vec![0;1<<20])});
    assert!(request(&big).is_err());
    assert!(encode(&big).is_ok());
    let mut nested = json!({"_":"inputPeerSelf"});
    for _ in 0..67 {
        nested = json!({"_":"inputDialogPeer","peer":nested});
    }
    assert!(request(&nested).is_err());
}
