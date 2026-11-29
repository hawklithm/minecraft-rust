//! Persistent AES-128 / CFB-8 cipher (IV = key[0..16]), replicated from
//! `net.minecraft.util.CryptManager.createCipher` (L191: `AES/CFB8/NoPadding`) and
//! `net.minecraft.network.NettyEncryptionTranslator` (streaming `Cipher.update`,
//! so the feedback register persists across packets on one connection).

use aes::Aes128;
use aes::cipher::{BlockEncrypt, KeyInit};
use generic_array::GenericArray;

/// One-direction CFB8 with a persistent feedback register.
pub struct Cfb8 {
    cipher: Aes128,
    iv: [u8; 16],
    encrypting: bool,
}

impl Cfb8 {
    pub fn new_encryptor(key: &[u8; 16]) -> Self {
        Cfb8 { cipher: Aes128::new_from_slice(key).unwrap(), iv: *key, encrypting: true }
    }
    pub fn new_decryptor(key: &[u8; 16]) -> Self {
        Cfb8 { cipher: Aes128::new_from_slice(key).unwrap(), iv: *key, encrypting: false }
    }
    /// In-place CFB8 over `buf`, continuing the feedback state. In CFB-8 the
    /// feedback always advances with the *ciphertext* byte (output when encrypting,
    /// input when decrypting).
    pub fn process(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            let original = *b;
            let mut block: GenericArray<u8, typenum::U16> = self.iv.into();
            self.cipher.encrypt_block(&mut block);
            *b = original ^ block[0];
            let ct = if self.encrypting { *b } else { original };
            self.iv.copy_within(1..16, 0);
            self.iv[15] = ct;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfb8_matches_native_cipher_across_packet_boundaries() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../component_core/data/login_crypto_26_3.json")).unwrap();
        let bytes = |key: &str| hex::decode(fixture[key].as_str().unwrap()).unwrap();
        let key: [u8; 16] = bytes("shared_secret").try_into().unwrap();
        let mut data = bytes("plaintext");
        let mut enc = Cfb8::new_encryptor(&key);
        for part in data.chunks_mut(2) { enc.process(part); }
        assert_eq!(data, bytes("ciphertext"));
        let mut dec = Cfb8::new_decryptor(&key);
        for part in data.chunks_mut(5) { dec.process(part); }
        assert_eq!(data, bytes("plaintext"));
    }

    #[test]
    fn roundtrip() {
        let key = [0x42u8; 16];
        let mut enc = Cfb8::new_encryptor(&key);
        let mut dec = Cfb8::new_decryptor(&key);
        let msg = b"minecraft 1.7.10 client";
        let mut a = msg.to_vec();
        enc.process(&mut a);
        dec.process(&mut a);
        assert_eq!(a, msg);
    }
}
