//! Native protocol-777 encryption request/response payloads; RSA and account
//! authentication belong to the connection that consumes these checked fields.
use crate::{varint, Error, MAX_WIRE_BYTES};

#[derive(Debug, PartialEq, Eq)]
pub struct Hello<'a> {
    pub server_id: &'a str,
    pub public_key: &'a [u8],
    pub challenge: &'a [u8],
    pub should_authenticate: bool,
}

/// The session service's compact or canonical profile UUID representation.
pub fn profile_uuid(text: &str) -> Option<[u8; 16]> {
    let mut hex = Vec::with_capacity(32);
    if text.len() == 36 {
        for (index, byte) in text.bytes().enumerate() {
            if [8, 13, 18, 23].contains(&index) {
                if byte != b'-' { return None; }
            } else { hex.push(byte); }
        }
    } else if text.len() == 32 { hex.extend_from_slice(text.as_bytes()); }
    else { return None; }
    let mut uuid = [0u8; 16];
    for (out, pair) in uuid.iter_mut().zip(hex.chunks_exact(2)) {
        let hi = (pair[0] as char).to_digit(16)? as u8;
        let lo = (pair[1] as char).to_digit(16)? as u8;
        *out = hi << 4 | lo;
    }
    Some(uuid)
}

fn bytes<'a>(cursor: &mut crate::Cursor<'a>) -> Result<&'a [u8], Error> {
    let size = cursor.varint()? as usize;
    if size > MAX_WIRE_BYTES { return Err(Error::Limit); }
    cursor.take(size)
}

pub fn decode_hello(payload: &[u8]) -> Result<Hello<'_>, Error> {
    if payload.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut cursor = crate::Cursor::new(payload, 0);
    let server_id = std::str::from_utf8(bytes(&mut cursor)?).map_err(|_| Error::Invalid)?;
    if server_id.len() > 60 || server_id.encode_utf16().count() > 20 { return Err(Error::Limit); }
    let public_key = bytes(&mut cursor)?;
    let challenge = bytes(&mut cursor)?;
    let should_authenticate = cursor.take(1)?[0] != 0;
    if cursor.remaining() != 0 { return Err(Error::Invalid); }
    Ok(Hello { server_id, public_key, challenge, should_authenticate })
}

pub fn encode_hello(hello: &Hello<'_>) -> Result<Vec<u8>, Error> {
    if hello.server_id.encode_utf16().count() > 20 { return Err(Error::Limit); }
    let mut out = Vec::new();
    for field in [hello.server_id.as_bytes(), hello.public_key, hello.challenge] {
        if field.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
        varint(&mut out, field.len() as u32);
        if out.len().saturating_add(field.len()) >= MAX_WIRE_BYTES { return Err(Error::Limit); }
        out.extend_from_slice(field);
    }
    out.push(u8::from(hello.should_authenticate));
    if out.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
    Ok(out)
}

pub fn decode_key(payload: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    if payload.len() > MAX_WIRE_BYTES { return Err(Error::Limit); }
    let mut cursor = crate::Cursor::new(payload, 0);
    let shared_secret = bytes(&mut cursor)?;
    let challenge = bytes(&mut cursor)?;
    if cursor.remaining() != 0 { return Err(Error::Invalid); }
    Ok((shared_secret, challenge))
}

pub fn encode_key(secret: &[u8], challenge: &[u8]) -> Result<Vec<u8>, Error> {
    if secret.len().saturating_add(challenge.len()) > MAX_WIRE_BYTES {
        return Err(Error::Limit);
    }
    let mut out = Vec::new();
    for field in [secret, challenge] {
        varint(&mut out, field.len() as u32);
        if out.len().saturating_add(field.len()) > MAX_WIRE_BYTES { return Err(Error::Limit); }
        out.extend_from_slice(field);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encryption_payloads_check_lengths_and_reject_truncation_and_extra_fields() {
        let hello = Hello { server_id: "", public_key: &[1, 2], challenge: &[3, 4, 5, 6], should_authenticate: true };
        let wire = encode_hello(&hello).unwrap();
        assert_eq!(decode_hello(&wire).unwrap(), hello);
        let mut nonzero = wire.clone();
        *nonzero.last_mut().unwrap() = 255;
        assert!(decode_hello(&nonzero).unwrap().should_authenticate);
        for len in 0..wire.len() { assert!(decode_hello(&wire[..len]).is_err()); }
        let mut trailing = wire; trailing.push(0);
        assert!(decode_hello(&trailing).is_err());
        let key = encode_key(&[7; 128], &[8; 128]).unwrap();
        assert_eq!(decode_key(&key), Ok((&[7; 128][..], &[8; 128][..])));
        assert!(decode_key(&key[..key.len() - 1]).is_err());
        let mut trailing = key; trailing.push(0);
        assert!(decode_key(&trailing).is_err());
        let compact = "11111111222233334444555555555555";
        assert_eq!(profile_uuid(compact), profile_uuid("11111111-2222-3333-4444-555555555555"));
        assert!(profile_uuid(compact).is_some());
        assert!(profile_uuid("11111111/2222/3333/4444/555555555555").is_none());
    }
}
