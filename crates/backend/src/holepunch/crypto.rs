//! The small set of Java-compatible cryptography the holepunch login and TLS camouflage use.

use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
use aes::{Aes128, Aes256};
use aws_lc_rs::rsa::{Pkcs1PublicEncryptingKey, PublicEncryptingKey};
use hmac::{Hmac, Mac};
use sha2::Sha256;

#[derive(thiserror::Error, Debug)]
pub enum CryptoError {
    #[error("cryptography error: {0}")]
    Crypto(#[from] aws_lc_rs::error::Unspecified),
    #[error("invalid RSA public key")]
    InvalidPublicKey,
    #[error("invalid AES key length: {0}")]
    InvalidKeyLength(usize),
    #[error("cipher changed the length of the stream: {0} -> {1}")]
    LengthChanged(usize, usize),
}

pub struct RsaPublicKey(Pkcs1PublicEncryptingKey);

impl RsaPublicKey {
    pub fn from_der(der: &[u8]) -> Result<Self, CryptoError> {
        let key = PublicEncryptingKey::from_der(der).map_err(|_| CryptoError::InvalidPublicKey)?;
        Pkcs1PublicEncryptingKey::new(key).map(Self).map_err(|_| CryptoError::InvalidPublicKey)
    }

    pub fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut output = vec![0u8; self.0.ciphertext_size()];
        let length = self.0.encrypt(data, &mut output)?.len();
        output.truncate(length);
        Ok(output)
    }
}

/// Minecraft's `AES/CFB8/NoPadding` stream, with the shared secret doubling as the IV.
pub struct Cfb8 {
    cipher: Aes128,
    register: [u8; 16],
    decrypt: bool,
}

impl Cfb8 {
    fn new(secret: &[u8; 16], decrypt: bool) -> Self {
        Self {
            cipher: Aes128::new(GenericArray::from_slice(secret)),
            register: *secret,
            decrypt,
        }
    }

    pub fn encrypt(secret: &[u8; 16]) -> Result<Self, CryptoError> {
        Ok(Self::new(secret, false))
    }

    pub fn decrypt(secret: &[u8; 16]) -> Result<Self, CryptoError> {
        Ok(Self::new(secret, true))
    }

    pub fn update(&mut self, input: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut output = Vec::with_capacity(input.len());
        for &byte in input {
            let mut block = GenericArray::clone_from_slice(&self.register);
            self.cipher.encrypt_block(&mut block);
            let ciphertext = byte ^ block[0];
            output.push(ciphertext);
            self.register.rotate_left(1);
            self.register[15] = if self.decrypt { byte } else { ciphertext };
        }
        Ok(output)
    }
}

pub fn aes_ecb_encrypt_block(key: &[u8], block: &[u8; 16]) -> Result<[u8; 16], CryptoError> {
    let mut block = GenericArray::clone_from_slice(block);
    match key.len() {
        16 => Aes128::new(GenericArray::from_slice(key)).encrypt_block(&mut block),
        32 => Aes256::new(GenericArray::from_slice(key)).encrypt_block(&mut block),
        length => return Err(CryptoError::InvalidKeyLength(length)),
    }
    Ok(block.into())
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<[u8; 32], CryptoError> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .map_err(|_| CryptoError::InvalidKeyLength(key.len()))?;
    mac.update(data);
    let bytes = mac.finalize().into_bytes();
    let mut output = [0u8; 32];
    output.copy_from_slice(&bytes);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reproduces_minecraft_cfb8() {
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let iv: [u8; 16] = std::array::from_fn(|i| 15 - i as u8);
        let plaintext = b"Hello world, Minecraft!";
        let expected = [
            0x68, 0xe7, 0x65, 0xac, 0xea, 0x6d, 0xa9, 0x9f, 0x91, 0xb1, 0x7b, 0x3b, 0xef, 0x5f, 0xab, 0xf0, 0xd4, 0x3d, 0x9e,
            0xde, 0xa7, 0x6e, 0xe2,
        ];
        // The IV is the shared secret in Minecraft; verify the open cipher with a distinct IV
        // against an OpenSSL-generated AES-128-CFB8 vector.
        let mut encrypt = Cfb8::encrypt(&key).unwrap();
        let ciphertext = encrypt.update(plaintext).unwrap();
        let mut decrypt = Cfb8::decrypt(&key).unwrap();
        assert_eq!(decrypt.update(&ciphertext).unwrap(), plaintext);
        let mut state = Cfb8 {
            cipher: Aes128::new(GenericArray::from_slice(&key)),
            register: iv,
            decrypt: false,
        };
        assert_eq!(state.update(plaintext).unwrap(), expected);
    }

    #[test]
    fn matches_standard_hmac_and_aes_ecb_vectors() {
        let hmac = hmac_sha256(&[0x0b; 20], b"Hi There").unwrap();
        let expected_hmac = [
            0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b, 0xf1, 0x2b, 0x88, 0x1d, 0xc2, 0x00,
            0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c, 0x2e, 0x32, 0xcf, 0xf7,
        ];
        assert_eq!(hmac, expected_hmac);

        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let block: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
        ];
        let expected = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a,
        ];
        assert_eq!(aes_ecb_encrypt_block(&key, &block).unwrap(), expected);
    }
}
