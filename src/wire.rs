use crate::{Client, Result, telegram::tl};

struct Request<'a>(&'a [u8]);
struct Response(Vec<u8>);

impl tl::Serializable for Request<'_> {
    fn serialize(&self, sink: &mut impl FnMut(&[u8])) {
        sink(self.0);
    }
}

impl tl::RemoteCall for Request<'_> {
    type Return = Response;
}

impl tl::Deserializable for Response {
    fn deserialize(cursor: &mut tl::Cursor<'_>) -> tl::deserialize::Result<Self> {
        let mut bytes = Vec::new();
        cursor.read_to_end(&mut bytes)?;
        Ok(Self(bytes))
    }
}

impl Client {
    /// Invoke a serialized TL function (including constructor ID) for `telegram::tl::LAYER`.
    pub async fn invoke_raw(&self, request: &[u8]) -> Result<Vec<u8>> {
        anyhow::ensure!(
            !request.is_empty() && request.len().is_multiple_of(4),
            "expected a nonempty, four-byte aligned TL function"
        );
        Ok(self.raw().invoke(&Request(request)).await?.0)
    }
}

#[test]
fn preserves_tl_bytes_without_length_prefix() {
    use tl::{Deserializable, Serializable};
    let bytes = tl::functions::Ping { ping_id: 123 }.to_bytes();
    assert_eq!(Request(&bytes).to_bytes(), bytes);
    assert_eq!(Response::from_bytes(&bytes).unwrap().0, bytes);
}
