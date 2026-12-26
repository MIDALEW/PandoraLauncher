//! The small set of Java-compatible cryptography the holepunch login and TLS camouflage use.

use openssl::{
    hash::MessageDigest,
    pkey::{PKey, Public},
    rsa::Padding,
    sign::Signer,
    symm::{Cipher, Crypter, Mode},
};

#[derive(thiserror::Error, Debug)]
pub enum CryptoError {
    #[error("cryptography error: {0}")]
    OpenSsl(#[from] openssl::error::ErrorStack),
    #[error("invalid RSA public key")]
    InvalidPublicKey,
    #[error("invalid AES key length: {0}")]
    InvalidKeyLength(usize),
    #[error("cipher changed the length of the stream: {0} -> {1}")]
    LengthChanged(usize, usize),
}

pub struct RsaPublicKey(PKey<Public>);

impl RsaPublicKey {
    pub fn from_der(der: &[u8]) -> Result<Self, CryptoError> {
        PKey::public_key_from_der(der).map(Self).map_err(|_| CryptoError::InvalidPublicKey)
    }

    pub fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let rsa = self.0.rsa()?;
        let mut output = vec![0u8; rsa.size() as usize];
        let length = rsa.public_encrypt(data, &mut output, Padding::PKCS1)?;
        output.truncate(length);
        Ok(output)
    }
}

/// Minecraft's `AES/CFB8/NoPadding` stream, with the shared secret doubling as the IV.
pub struct Cfb8(Crypter);

impl Cfb8 {
    pub fn encrypt(secret: &[u8; 16]) -> Result<Self, CryptoError> {
        Ok(Self(Crypter::new(Cipher::aes_128_cfb8(), Mode::Encrypt, secret, Some(secret))?))
    }

    pub fn decrypt(secret: &[u8; 16]) -> Result<Self, CryptoError> {
        Ok(Self(Crypter::new(Cipher::aes_128_cfb8(), Mode::Decrypt, secret, Some(secret))?))
    }

    pub fn update(&mut self, input: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut output = vec![0u8; input.len() + 16];
        let length = self.0.update(input, &mut output)?;
        if length != input.len() {
            return Err(CryptoError::LengthChanged(input.len(), length));
        }
        output.truncate(length);
        Ok(output)
    }
}

pub fn aes_ecb_encrypt_block(key: &[u8], block: &[u8; 16]) -> Result<[u8; 16], CryptoError> {
    let cipher = match key.len() {
        16 => Cipher::aes_128_ecb(),
        32 => Cipher::aes_256_ecb(),
        length => return Err(CryptoError::InvalidKeyLength(length)),
    };
    let mut crypter = Crypter::new(cipher, Mode::Encrypt, key, None)?;
    crypter.pad(false);
    let mut output = [0u8; 32];
    let length = crypter.update(block, &mut output)?;
    if length != 16 {
        return Err(CryptoError::LengthChanged(16, length));
    }
    let mut result = [0u8; 16];
    result.copy_from_slice(&output[..16]);
    Ok(result)
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<[u8; 32], CryptoError> {
    let key = PKey::hmac(key)?;
    let mut signer = Signer::new(MessageDigest::sha256(), &key)?;
    signer.update(data)?;
    let mut output = [0u8; 32];
    signer.sign(&mut output)?;
    Ok(output)
}
