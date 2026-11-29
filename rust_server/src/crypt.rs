//! Cryptography replicated from `net.minecraft.util.Crypt` and
//! `net.minecraft.core.UUIDUtil` (see FINDINGS_LEDGER.md E8).
//!
//!  - AES/CFB8/NoPadding with IV = key[0..16] (Crypt.java L191-196). The cipher is
//!    a single persistent feedback instance per connection, so we implement CFB8
//!    directly on an AES block cipher rather than a consuming stream-cipher API.
//!  - Offline UUID = MD5("OfflinePlayer:" + name) with version-3 / IETF variant
//!    bits set (UUIDUtil.java L105-112).
//!  - RSA-1024 key pair; SPKI DER for the ClientboundHelloPacket
//!    (`keyPair.getPublic().getEncoded()`).
//!  - Session digest is Java's signed BigInteger hex of SHA1(server ID in
//!    ISO-8859-1 || shared secret || public-key SPKI).

use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit};
use generic_array::GenericArray;
use rand::Rng;
use rsa::pkcs1v15::Pkcs1v15Encrypt;
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha1::{Digest, Sha1};

/// Persistent AES-128 / CFB-8 cipher with IV = key (Minecraft convention).
/// In CFB-8 the feedback register always advances with the *ciphertext* byte:
/// for encryption that is the output, for decryption it is the input. The
/// `encrypting` flag selects which, matching Java's ENCRYPT_MODE / DECRYPT_MODE
/// Cipher instances. Repeated `process` calls on one instance form a single
/// continuous keystream (vanilla keeps one Cipher per direction per connection).
pub struct Cfb8 {
    cipher: Aes128,
    iv: [u8; 16],
    encrypting: bool,
}

impl Cfb8 {
    pub fn new_encryptor(key: &[u8; 16]) -> Self {
        let cipher = Aes128::new_from_slice(key).expect("aes128 key");
        Cfb8 { cipher, iv: *key, encrypting: true }
    }
    pub fn new_decryptor(key: &[u8; 16]) -> Self {
        let cipher = Aes128::new_from_slice(key).expect("aes128 key");
        Cfb8 { cipher, iv: *key, encrypting: false }
    }
    /// In-place CFB8 over `buf`, continuing the feedback state.
    pub fn process(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            let original = *b;
            let mut block: GenericArray<u8, typenum::U16> = self.iv.into();
            self.cipher.encrypt_block(&mut block);
            *b = original ^ block[0];
            // F = (F << 8) | ciphertext_byte
            let ct = if self.encrypting { *b } else { original };
            self.iv.copy_within(1..16, 0);
            self.iv[15] = ct;
        }
    }
}

/// One-shot encrypt/decrypt helpers (fresh IV each call).
pub fn aes_cfb8_encrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut cfb = Cfb8::new_encryptor(key);
    let mut out = data.to_vec();
    cfb.process(&mut out);
    out
}

pub fn aes_cfb8_decrypt(key: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut cfb = Cfb8::new_decryptor(key);
    let mut out = data.to_vec();
    cfb.process(&mut out);
    out
}

/// Native Crypt.generateKeyPair (RSA-1024), used at dedicated-server startup.
pub fn generate_key_pair() -> (RsaPublicKey, RsaPrivateKey) {
    let mut rng = rand::thread_rng();
    let private = RsaPrivateKey::new(&mut rng, 1024).expect("RSA key generation");
    let public = RsaPublicKey::from(&private);
    (public, private)
}

/// X.509 SubjectPublicKeyInfo DER of the RSA public key.
pub fn public_key_der(public: &RsaPublicKey) -> Vec<u8> {
    use pkcs8::spki::EncodePublicKey;
    public.to_public_key_der().expect("spki der").as_ref().to_vec()
}

/// Decrypt a client-provided RSA-encrypted 16-byte shared secret (PKCS1 v1.5).
pub fn rsa_decrypt(private: &RsaPrivateKey, ciphertext: &[u8]) -> Option<Vec<u8>> {
    private
        .decrypt(Pkcs1v15Encrypt, ciphertext)
        .ok()
        .filter(|k| k.len() == 16)
}

/// Offline UUID (RFC4122 v3 name-based from MD5).
pub fn offline_player_uuid(name: &str) -> [u8; 16] {
    let mut md5 = md5::Md5::new();
    md5.update(format!("OfflinePlayer:{}", name).as_bytes());
    let digest = md5.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest);
    bytes[6] = (bytes[6] & 0x0F) | 0x30; // version 3
    bytes[8] = (bytes[8] & 0x3F) | 0x80; // IETF variant
    bytes
}

/// Validate the actual ServerboundKeyPacket before enabling stream encryption.
pub fn login_shared_secret(private: &RsaPrivateKey, payload: &[u8], challenge: &[u8]) -> Option<[u8; 16]> {
    let (encrypted_key, encrypted_challenge) = component_core::login_crypto::decode_key(payload).ok()?;
    if private.decrypt(Pkcs1v15Encrypt, encrypted_challenge).ok()?.as_slice() != challenge {
        return None;
    }
    rsa_decrypt(private, encrypted_key)?.try_into().ok()
}

/// SessionService.joinServer/hasJoinedServer share this signed SHA1 digest.
pub fn session_digest(server_id: &str, shared: &[u8; 16], public_key: &[u8]) -> String {
    let mut hasher = Sha1::new();
    // Java's charset encoder substitutes one '?' for each unmappable scalar.
    hasher.update(server_id.chars().map(|c| u8::try_from(c as u32).unwrap_or(b'?')).collect::<Vec<_>>());
    hasher.update(shared);
    hasher.update(public_key);
    let digest = hasher.finalize();
    let value = rsa::BigUint::from_bytes_be(&digest);
    if digest[0] & 0x80 != 0 {
        format!("-{:x}", (rsa::BigUint::from(1u8) << 160usize) - value)
    } else {
        format!("{value:x}")
    }
}

/// Random 4-byte int32 (little-endian), the login challenge.
pub fn random_int32_le() -> [u8; 4] {
    let mut rng = rand::thread_rng();
    let v: i32 = rng.gen();
    v.to_le_bytes()
}

/// Session ID: a fresh random UUID v4.
pub fn random_session_uuid() -> [u8; 16] {
    let mut b = [0u8; 16];
    let mut rng = rand::thread_rng();
    rng.fill(&mut b[..]);
    b[6] = (b[6] & 0x0F) | 0x40; // version 4
    b[8] = (b[8] & 0x3F) | 0x80; // variant
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_login_crypto_vectors_and_key_response() {
        use rsa::pkcs8::DecodePrivateKey;
        use rsa::traits::PublicKeyParts;
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/login_crypto_26_3.json")).unwrap();
        let bytes = |name: &str| hex::decode(fixture[name].as_str().unwrap()).unwrap();
        let key: [u8; 16] = bytes("shared_secret").try_into().unwrap();
        let plaintext = bytes("plaintext");
        let ciphertext = bytes("ciphertext");
        let mut actual = plaintext.clone();
        let mut enc = Cfb8::new_encryptor(&key);
        for chunk in actual.chunks_mut(3) { enc.process(chunk); }
        assert_eq!(actual, ciphertext, "Native Crypt.getCipher AES/CFB8 vector");
        let mut dec = Cfb8::new_decryptor(&key);
        for chunk in actual.chunks_mut(1) { dec.process(chunk); }
        assert_eq!(actual, plaintext);
        let public_key = bytes("public_spki");
        for row in fixture["session_hashes"].as_array().unwrap() {
            assert_eq!(session_digest(row["server_id"].as_str().unwrap(), &key, &public_key), row["signed_hash"].as_str().unwrap());
        }
        let private = RsaPrivateKey::from_pkcs8_der(&bytes("synthetic_private_pkcs8")).unwrap();
        let challenge = bytes("challenge");
        let response = bytes("serverbound_key");
        assert_eq!(login_shared_secret(&private, &response, &challenge), Some(key));
        assert!(login_shared_secret(&private, &response, &[0; 4]).is_none());
        assert!(login_shared_secret(&private, &response[..response.len() - 1], &challenge).is_none());
        let hello = component_core::login_crypto::Hello { server_id: "", public_key: &public_key, challenge: &challenge, should_authenticate: true };
        assert_eq!(component_core::login_crypto::encode_hello(&hello).unwrap(), bytes("clientbound_hello"));
        let (public, _) = generate_key_pair();
        assert_eq!(public.n().bits(), fixture["native_rsa_bits"].as_u64().unwrap() as usize);
    }

    #[test]
    fn offline_uuid_version_bits() {
        let u = offline_player_uuid("Notch");
        assert_eq!(u[6] & 0xF0, 0x30, "version must be 3");
        assert_eq!(u[8] & 0xC0, 0x80, "variant must be IETF");
    }

    #[test]
    fn cfb8_roundtrip_persistent() {
        let key = [0x42u8; 16];
        // Two sequential process() calls must form one continuous stream.
        let mut a = b"hello".to_vec();
        let mut b = b" world".to_vec();
        let mut c1 = Cfb8::new_encryptor(&key);
        c1.process(&mut a);
        c1.process(&mut b);
        let combined = b"hello world";
        let mut c2 = Cfb8::new_encryptor(&key);
        let mut enc = combined.to_vec();
        c2.process(&mut enc);
        assert_eq!(a, enc[..5]);
        assert_eq!(b, enc[5..]);
        // decryptor reverses
        let mut dec = Cfb8::new_decryptor(&key);
        dec.process(&mut enc);
        assert_eq!(enc, combined);
    }

    #[test]
    fn cfb8_matches_one_shot_helper() {
        let key = [0x42u8; 16];
        let pt = *b"hello world! this is my plaintext.";
        let ct = aes_cfb8_encrypt(&key, &pt);
        let rt = aes_cfb8_decrypt(&key, &ct);
        assert_eq!(rt, pt);
    }
}
